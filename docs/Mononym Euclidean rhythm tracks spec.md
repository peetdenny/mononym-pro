# Mononym: Euclidean rhythm tracks spec

Dec 20, 2026 · @Peet Denny

## Summary and scope

Mononym gets a new **Euclidean track** type. Each track generates a k-of-n Euclidean pattern and triggers a chosen sample on every hit. Up to 8 tracks run together on one shared clock, so you can hear how different patterns phase against each other. The Rhythm panel replaces the sample grid at the bottom of the window. The microtonal piano rolls stay, but become plain note-painting rolls with no Euclidean controls.

**In scope for v1**

- New Euclidean track type: steps (n), pulses (k), rotation, start offset, sample, velocity, pitch, mute
- Polymeter timing: every Rhythm track advances one step at a shared, selectable step length; piano rolls stay on 16ths
- Parameter edits take effect at the start of that track’s next cycle
- Circular display per track, sized so several fit in a row; 1 track by default, up to 8
- Global reset, plus a readout of when all tracks next line up
- Removal of the sample grid, keyboard sample triggering and the Euclidean controls on the piano rolls

**Out of scope for v1** (see Future versions)

- Accents or a second Euclidean layer
- Rendering a pattern into a normal step track
- Polyrhythm mode (per-track step rate)
- Any link between these tracks and the microtonal tuning system

## Timing model

One master clock drives everything at a fine resolution. The piano rolls and the Rhythm panel each count their own steps from it. All Rhythm tracks share one step length and move forward one step at a time (polymeter), so patterns of different lengths drift against each other and realign on a fixed cycle.

**Master clock**

- The master clock runs at `PPQ = 96` ticks per quarter note at project tempo. Extend the existing sequencer’s clock and audio scheduler to this resolution; do not add a second timer.
- `globalTick` is an integer that counts up from 0 when transport starts or resets.
- **Piano rolls are unchanged:** they stay on 16th notes (24 ticks a step), whatever the Rhythm step length is set to.
- **Rhythm step length** is a Rhythm panel setting that applies only to Rhythm tracks: 8th = 48 ticks, 16th = 24 (default), 32nd = 12, 16th triplet = 16. `ticksPerStep` is that value.
- `globalStep = floor(globalTick / ticksPerStep)`. Rhythm tracks act only when `globalTick` is an exact multiple of `ticksPerStep`.
- Changing the step length while playing takes effect on the next bar (4 beats, 384 ticks from Play or Reset), and every track keeps its place (no jump). Every step length divides a bar, so bars always fall on Rhythm steps, and clip launches line up with the piano rolls. The alignment readout recalculates.
- This leaves room for a per-track step length later (polyrhythm mode) without changing the clock.

**Per-track position**

- `offset` (o, integer steps, 0 to 31): how many steps the track waits after `globalStep` 0 before its step 0. The track is silent while `globalStep < o`.
- After that, `step = (globalStep - o) mod n`, until a live edit moves the track (see Live edits). From then on each track keeps its own position.
- `rotation` (r, 0 to n-1) turns the pattern within its own cycle: `pattern[i] = base[(i + r) mod n]`, so a higher r shifts hits earlier. Rotation changes the pattern; offset changes when it starts.

**Alignment cycle**

- With all offsets at 0, every track is back on step 0 together every `LCM(n1, n2, …)` steps. Example: 3-of-8 with 5-of-7 realigns every 56 steps.
- With offsets, the period is still the LCM, but the shared restart point moves. Next alignment = the smallest step s ≥ now where `(s - oi) mod ni = 0` for every active track with `s ≥ oi`. Compute it by stepping through candidates (the LCM of 8 tracks up to 32 steps can be large; cap the search and show “> N bars” if it is exceeded).
- Muted tracks count towards alignment.

## Track data model and algorithm

Each Euclidean track is one record. Validation is clamped, not rejected: for example, if `pulses` > `steps`, set pulses = steps.

| Field | Type | Range | Default | Notes |
| --- | --- | --- | --- | --- |
| id | string | unique | generated |  |
| name | string |  | “Track 1” etc. |  |
| steps (n) | int | 1 to 32 | 8 |  |
| pulses (k) | int | 0 to n | 3 | 0 = silent, n = every step |
| rotation (r) | int | 0 to n-1 | 0 | Re-clamped when n changes |
| offset (o) | int, steps | 0 to 31 | 0 |  |
| sampleId | ref | loaded samples | none | No sample = track shows hits but makes no sound |
| velocity | float | 0.0 to 1.0 | 0.8 | Applied as gain on every hit |
| pitch | float, semitones | -24 to +24 | 0 | Playback-rate shift, rate = 2^(pitch/12); fractions allowed; independent of the microtonal system |
| muted | bool |  | false |  |
| pending | (engine) |  |  | The engine holds the latest edit as a target and reports whether one is waiting; the UI doesn't store it |

Saving and loading is out of scope: the app has no project file yet, and that will get its own spec. Keep the track types serde-serialisable so they can be saved later.

**Algorithm**

Use Bjorklund’s algorithm in its canonical form (as in Toussaint, *The Euclidean Algorithm Generates Traditional Musical Rhythms*, 2005): the base pattern always starts with a hit on step 0, then rotation is applied. Other methods, such as the Bresenham formula `(i*k) mod n < k`, give rotated versions of the same patterns and will fail these tests. Cache the pattern and recompute only when n, k or r change.

Required unit tests (rotation 0; x = hit, . = rest):

| k, n | Expected |
| --- | --- |
| 1, 4 | `x...` |
| 2, 5 | `x.x..` |
| 3, 4 | `xxx.` |
| 3, 7 | `x.x.x..` |
| 3, 8 | `x..x..x.` |
| 4, 7 | `x.x.x.x` |
| 4, 9 | `x.x.x.x..` |
| 5, 7 | `x.xx.xx` |
| 5, 8 | `x.xx.xx.` |
| 5, 12 | `x..x.x..x.x.` |
| 5, 16 | `x..x..x..x..x...` |
| 7, 12 | `x.xx.x.xx.x.` |
| 0, 8 | `........` |
| 8, 8 | `xxxxxxxx` |

Also test rotation: 3-of-8 with r = 1 gives `..x..x.x`.

The pattern generator must be a pure function `euclid(k, n, r) -> bool[]` with no audio or UI dependencies, so it can be tested on its own.

## Playback, live edits and reset

On every Rhythm step boundary, each unmuted track whose current step is a hit plays its sample once, scheduled ahead on the audio clock (sample-accurate, not on a UI timer).

**Triggering a hit**

- Play `sampleId` at `velocity` gain and `pitch` playback rate, through the existing sample playback path.
- If the sample is still playing from the previous hit, start a new voice and let the old one finish. Keep the existing voice limit; if it is reached, drop the oldest voice.
- Hits from different tracks on the same step must play at exactly the same time.

**Live edits** (as built, December 2026)

- **Steps** lands on the track's next step and continues from the same place: on step 4 of 8, changing to 12 plays step 5 of 12 next. If that step doesn't exist in the new length (on step 6 of 8, changing to 4), the track starts a new cycle at step 0: the old cycle has passed the new end, so step 0 is the honest place to go on. Hits and rotation are re-clamped to the new length at once.
- **Hits, rotation and offset** are held by the engine and applied when the track next reaches step 0. Until then, the current pattern keeps playing. Several edits before then merge, and the latest value wins.
- **A step clicked in a by-hand clip** is heard the next time that step comes round. Switching between Euclidean and By hand waits for step 0. See the by-hand clips spec.
- An **offset** change delays that step 0 by `(new − old) mod n` steps; the track is silent until then.
- Sample, level, pitch, mute and solo apply immediately, even while another edit is waiting.
- Each track holds up to 8 clips and these rules apply to the clip it is playing. Launching another clip, stopping a track, and a track added while playing all land on the next bar (see the Rhythm clips spec).
- When transport is stopped, every edit applies at once.
- The rings draw what is playing. The clip selected for editing, when it differs from that (an edit still to land, or another clip), shows as faint dots just outside the ring. A silent track draws its selected clip dimmed. The lanes and the alignment readout account for edits from the step they will land on.

**Reset**

- **Reset** restarts the clock at `globalTick` 0, applies all waiting edits and queued clip launches, and restarts every Rhythm track from its offset, and restarts the piano rolls too. When playing, it happens on the next Rhythm step and playback carries on without stopping.
- Stop then Play also starts from `globalTick` 0.

**Sound routing**

- Each track has its own bus in the sampler, so its level, mute and solo ramp only that track (about 10 ms for level, 5 ms for mute and solo).
- Samples live in a per-project registry with stable ids in the engine's sample table. Browsing another bank doesn't change what tracks play; a sample is added to the project when a track picks it. Two samples with the same name from different banks get distinct names ("Kick", "Kick (2)").

## User interface

The Euclidean panel is a single horizontal row of compact track cards. It opens with one card and has an **Add track** button, which disappears once there are 8 cards.

**Track card** (about 160 px wide, so 8 fit across a typical laptop screen; wrap to a second row if the window is narrower)

- **Ring:** n dots evenly spaced around a circle, step 0 at 12 o’clock, going clockwise. Hits are filled, rests are hollow. If an offset is set, a small marker outside the ring shows where the master clock’s tick 0 falls, so the offset can be seen.
- **Playhead:** the current step is highlighted, and a hit pulses briefly when it plays.
- **Pending edit:** the queued pattern is drawn as a faint outer ring until it takes effect.
- **Readout** under the ring: `k / n`, plus `r` and `+o` when they aren’t zero, for example `5/7 r2 +1`.
- **Controls:** steppers or drag-numbers for n, k, r and o; a sample dropdown listing loaded samples; small knobs for velocity and pitch; mute; delete (with confirmation if it’s the last track).
- Track name, editable inline.

**Global strip above the cards**

- Step length selector (8th / 16th / 32nd / 16th triplet).
- **Reset** button.
- **Alignment readout:** “Cycle: 56 steps · next alignment in 23 steps” (in bars as well when the step is a 16th: “3.5 bars”). Updates live and accounts for pending edits once they apply.

**Nice to have, if cheap:** an “overlay” ring that draws all tracks’ hits on one circle of length LCM, so you can see where they coincide. Skip if the LCM is over 128.

## Visual design (egui)

The Rhythm panel replaces the sample grid at the bottom of the window. It uses the dark styling of the piano rolls, and the rest of the window moves to the same dark theme so the app no longer mixes light chrome with dark content. The mockup below is the target; match its layout and proportions, not its exact pixels.

&#91;image: Mockup of the Rhythm panel: header strip with step length, reset, bank and cycle readout; four track cards with rings for 3/8, 5/7 (with a queued edit to 5/9), a muted 5/12 and 7/16; an Add track card\]

**Fixes to carry across the whole app** (from the current screens)

- **One theme.** Set `ctx.set_visuals(Visuals::dark())`, then override the colours below. Today the light chrome and the dark rolls fight each other.
- **Label before control.** Today it’s `[slider] 16 Steps`; it should read `Steps [16]`.
- **No slider plus number box for small integers.** For steps, pulses, rotation and offset, use a single `egui::DragValue` with `.range()`. Drag to change, click to type, scroll to nudge. It halves the width of every control row.
- **Shorter sample names.** Strip the prefix that all samples in a bank share (“30 Strings To Tape TOM 1501 F#0” becomes “F#0”) and show the bank name once, dimmed.
- **Hints go in tooltips** (`.on_hover_text()`), not as grey sentences along the toolbar.

**Layout**

- `TopBottomPanel::bottom("rhythm")`, resizable, default height about 330 px. The piano rolls keep the `CentralPanel`.
- **Header strip** (one row, 34 px): `RHYTHM` label, Step length combo, Reset button, Bank combo, Choose folder. Right-aligned: **Cycle 56** in bold, then “next alignment in 23 steps (1.4 bars)”, with a 3 px progress bar underneath showing progress through the current cycle.
- **Cards** go in a `ScrollArea::horizontal()`: 176 px wide, 286 px tall, 12 px gap, 10 px corner radius. The last slot is a dashed “+ Add track” card showing “4 of 8”, hidden once there are 8 tracks.

**Track card, top to bottom**

1. 3 px colour bar along the top edge in the track colour.
2. Header: colour dot, name (double-click to rename), **M** mute toggle (amber fill when on), **×** delete.
3. Ring, 104 px across, drawn with `ui.painter()`:
   - Faint guide circle. A short tick above 12 o’clock marks step 0; steps run clockwise.
   - Hit: filled dot, radius 5.5, track colour. Rest: hollow circle, radius 3.5, 1.5 px stroke, `#4A505E`.
   - Playhead: 1.5 px white halo around the current step. When a hit fires, add a soft glow in the track colour that fades over about 120 ms (`ctx.animate_value_with_time`).
   - Offset: a small grey triangle just inside the ring where master tick 0 falls.
   - Pending edit: the queued pattern as small dots on an outer ring at 35% opacity, plus “→ 5/9” under the centre text.
   - Centre: `k/n` in 22 px bold; underneath, `r2 +1` in 11 px monospace, shown only when not zero.
   - Scrolling the mouse wheel over the ring changes rotation.
4. Four `DragValue`s in a row labelled N, K, R, +O (9 px bold caps above each box).
5. Sample row: a combo showing the short sample name in bold and the bank name dimmed. As built, the menu lists the project's samples, each with a ▶ to hear it, and Browse… opens the sample browser, which is where new samples come from (see the sample browser spec).
6. Bottom row: VEL as a thin bar in the track colour (drag to set) and PITCH as a `DragValue` in semitones (`-3.5`).

A muted card draws its colours at 30% opacity and keeps its text readable.

**Colours**

| Role | Hex |
| --- | --- |
| Window background | `#111216` |
| Card fill | `#1D2027` |
| Card and control border | `#2A2E38` |
| Control fill | `#262A34` |
| Text | `#E6E8EE` |
| Secondary text | `#8A90A0` |
| Labels and hints | `#555B69` |
| Track colours, in order | `#5AA9E6` blue, `#5CC99A` green, `#F2B84B` amber, `#E879A6` pink, `#A78BFA` violet, `#4FD1C5` teal, `#F2836B` coral, `#B5D86A` lime |

The first two track colours match Roll 1 and Roll 2. Use one shared palette so a colour always means the same voice across the app.

**Implementation notes**

- Make the card a reusable function: `fn euclid_card(ui: &mut Ui, track: &mut EuclidTrack, playhead: Option<usize>) -> CardResponse`. The ring is its own function with no access to app state.
- While transport is running, call `ctx.request_repaint()` every frame. When stopped, repaint only on input.
- The playhead position shown in the UI must come from the audio thread’s tick count (for example an `AtomicU64`), not a UI timer, or the rings will drift from what you hear.
- Use 13 px Inter (or the current UI font) for labels and a monospace font for every number, so values don’t jitter as they change.

## Migration: replacing the sample grid

The Rhythm panel replaces the sample grid at the bottom of the window. Sample loading stays; the grid and the way it triggers samples go. The microtonal piano rolls stay.

**Removed**

- The sample grid: one cell per sample, each with a cents box and a key-binding box.
- Triggering samples from the computer keyboard, plus the shift = loud and alt = soft modifiers.

**Kept, moved into the Rhythm header strip**

- Choose folder, the Bank dropdown and drag-and-drop loading of folders or files. The current folder path appears as a tooltip on the Bank dropdown instead of a long line of text.

**Removed from the piano rolls**

- The Pulses, Rotation and Polyrhythm controls on each roll, and the code behind them. Rolls become plain piano rolls: you paint notes where you want them, at the length you want.
- Each roll keeps its Voice dropdown, the shared Steps and New note length controls, and paint, resize and erase.
- Any notes a roll currently shows, including ones the old Euclidean logic placed, become ordinary notes when an existing project loads. Nothing a user has placed disappears.
- The only Euclidean code left in the app is `euclid(k, n, r)` and the Rhythm panel.

1. Before changing anything, list every file, module and UI element for the sample grid, keyboard triggering and the rolls’ Euclidean controls, and where each touches the microtonal code. Report that list before deleting anything.
2. Build the Rhythm panel alongside the sample grid, then swap it in.
3. Remove the Pulses, Rotation and Polyrhythm controls from the rolls, and their pattern logic. Keep note painting, resizing, erasing, Voice and the microtonal pitch handling exactly as they are.
4. Delete the sample grid UI, the keyboard triggering and their tests. Leave no unused imports or dead code.
5. Run the existing microtonal tests before and after. They must pass unchanged, apart from tests that only covered the removed Euclidean roll controls, which go with them.

## Acceptance criteria

- [ ] All pattern tests in the algorithm table pass, plus the rotation test.
- [ ] With 3-of-8 and 5-of-7 at offset 0, both step 0s land together at step 0 and step 56, and at no step in between. The alignment readout shows a 56-step cycle.
- [ ] Setting 5-of-7 to offset 1 delays its first hit by exactly one step. Its hits stay one step later than they would be with offset 0.
- [ ] Changing a playing track from 3-of-8 to 5-of-8 halfway through its cycle has no audible effect until its next step 0. The pending ring shows in the meantime.
- [ ] Coinciding hits from different tracks start within 1 ms of each other (measured from the scheduled start times).
- [ ] Eight tracks at 16 steps and 140 BPM play for 5 minutes with no drift against the master clock and no dropouts.
- [ ] Reset while playing restarts every track from its offset on the next step, without stopping playback.
- [ ] The sample grid, keyboard triggering and the rolls’ Euclidean controls are gone. Sample banks still load, notes in existing projects still play where they were, and the microtonal tests pass unchanged.

## Future versions

- **Project save/load (next, its own spec):** a file format plus Save, Open and unsaved-changes handling, covering the rolls and Rhythm tracks.
- **Accents:** a second k-of-n layer per track that raises velocity on matching hits.
- **Render to piano roll:** copy a Euclidean pattern, or the full LCM cycle of several, into a piano roll as ordinary notes for hand editing.
- **Polyrhythm mode:** a per-track step length (×2, ×3/2, or “fit n steps into one bar”), using the same master clock.
- **Microtonal link:** let a track’s pitch come from the tuning system, e.g. a scale degree per track or per hit.
