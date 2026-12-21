# Mononym: scenes that pick any clip

Approved by Peet on 21 December 2026, and updated to describe what was built. This changes the scenes from the scenes and Perform view spec (PR 5). Where the two disagree about scenes, this spec wins. The Perform grid itself stays the same.

## The problem

Today scene n is "clip slot n on every track", so a scene can only combine 1.1 + 2.1 + 3.1. To get 1.1 + 2.3 + 3.2 you'd have to copy clips into one row, and a copy goes stale as soon as you edit the original.

## The change

- **The grid is each track's clips.** Column = track, and the 8 cells down it are that track's clips 1 to 8. The rows are no longer scenes, so there are no row numbers; instead each cell shows its address (track.clip, e.g. "2.3") at its right edge, faintly in empty cells. (Peet first read row 4 as scene 4, so the row numbers went.)
- **A scene is a list of choices, one per track:** play clip *n*, or stop. Scene 1 could be 1.1 + 2.3 + 3.2 + stop. There's only one copy of each clip, so editing clip 2.3 changes it in every scene that uses it.
- **The scene list** stays on the right, with a gap and a "Scenes" heading (with the hint "right-click to save a mix" under it), so it doesn't read as belonging to the rows next to it. It has the same 8 buttons, names, keys 1–8 and Stop all clips. Under each scene's name is what it plays, by address ("1.1 2.3 3.2"; tracks it stops are left out, cut short with "…" if long), or "Empty".

## Making and seeing scenes

- **Save what's playing:** right-click a scene and choose **Save what's playing**. Each track's playing clip (or a clip queued for the next bar) goes into the scene, and silent tracks are saved as stop. If the scene already has choices, it asks "Replace scene 3 with what's playing?" first. You jam by clicking clips, and when it sounds good you keep it.
- **Clear scene:** right-click a scene and choose **Clear**. An empty scene shows its name dimmed. Clicking it does nothing, and its tooltip says "Right-click to save what's playing".
- **Seeing a scene:** hover over a scene button and the cells it plays get a thick white outline. The ■ under each track it stops gets a white outline too.
- **Lit scene:** as now, a scene lights amber when exactly its choices are playing (stopped tracks silent).

## Launching

The same as now: every track switches on the next bar in one engine command, and "stop" stops that track. The command carries one choice per track instead of a row number. While stopped, launches apply at once.

## Edge cases

- **Deleting a clip** happens only in the Rhythm view (Peet's choice: the Perform view can't destroy anything, so its right-click menu has Rename, Edit and **Remove from scene ▸**, which lists the scenes that play that clip; picking one makes that scene stop the track, and the clip stays). If scenes use the clip, it asks first, naming them: "Clip 3.1 is in Scene 1 and Scene 4. Delete it? Those scenes will stop Euclid 3." Once deleted, those scenes stop that track.
- **A track with an empty slot selected** shows "+ New" under Steps (dashes under the rest), so a track whose last clip was deleted is never stuck.
- **A new track:** scene 1 plays its clip 1, and every other scene stops it. Save what's playing updates the rest.
- **Deleting a track** removes its choices from every scene, because the choices are stored with the track.

## Two small fixes from earlier today

- **Empty cells:** hovering shows a faint +, and double-clicking makes a clip there, copying the track's playing clip like + does. A single click still does nothing, so stray taps stay safe.
- **Clip strip in the Rhythm view:** each square shows its number (1–8) when hovered or selected, and the tooltip reads "Clip 2: Fast kick. Double-click to play it from the next bar", the same number as the second half of the grid's address.

## Engine

- `LaunchScene { picks: [u8; MAX_RHYTHM] }`, with each entry a clip slot or `SCENE_STOP` (0xFF) for stop, by engine lane slot. A pick of an empty slot also stops. It's still one heap-free command, so every track switches on the same bar.
- Nothing else changes.

## File format (v5)

- Each Rhythm track gets `scene_clips: [Option<usize>; 8]`. Entry n is that track's choice in scene n (`None` = stop). Scene names stay in `scenes`.
- **Migration from v4:** scene n picks clip n wherever the track has one, and stop where it doesn't. That's exactly today's behaviour, so old projects play the same.
- Validation: a choice pointing at an empty or missing slot becomes stop.

## Tests (no audio hardware)

- Engine: a scene with mixed choices (1.1 + 2.3 + stop) switches every track on one bar.
- Save what's playing: queued clips count, and silent tracks become stop.
- Lit-scene logic with mixed choices.
- Deleting a clip turns its scene choices into stop. Deleting a track drops its choices.
- v4 → v5 migration plays the same as before, and a round trip keeps the choices.

## Out of scope

A per-track "leave it playing" choice, where a scene changes the drums but doesn't touch the bass. It's a good idea, but it's one more state to understand, so I'd wait until the kids ask for it. Also out: roll clips (step 3), and the Launchpad.
