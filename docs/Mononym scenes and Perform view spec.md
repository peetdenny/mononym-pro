# Mononym: scenes and Perform view spec

> **Scenes changed after this was built.** A scene now picks any clip, or stop, for each track, and the grid's rows are clip numbers, not scenes. See "Mononym scenes pick any clip spec". The rest of this spec (the grid, names, clicks and keys) still holds.

Approved by Peet on 21 December 2026, and updated to describe what was built. This is step 2 of the clip grid plan. Step 1 (Rhythm clips, launched on the bar) is merged. Roll clips are step 3.

## What it adds

- A **Perform** view next to Rhythm and Rolls. It's a grid of Rhythm clips: each track is a column and each scene is a row, the same way round as Ableton and a Launchpad.
- **Scenes:** launching a scene launches every clip in its row on the next bar.
- **Names** for clips and scenes, so the grid says "Fast kick" instead of "3/8".

Rolls aren't in the grid yet. They keep playing as they do today.

## Model

- **Scene n** is clip slot n on every track. There are 8 scenes, because there are 8 slots. No new data is needed, just a name.
- **Launching a scene:** on the next bar, every track plays its clip in that row. A track whose cell in that row is **empty stops**. That's the "the row is what plays" rule we agreed, and it's how a scene can drop the drums out.
- Launching a scene while stopped chooses those clips at once, and Play starts them together.
- A scene launch goes to the engine as **one command** (`LaunchScene { scene }`), so every track switches on the same bar. Eight separate launches could be split across a bar if the UI stalled between them.
- **The scene button lights up** when every track is playing that row's clip, and every track with an empty cell in that row is silent. It doesn't remember "the last scene launched": once you launch a single clip from another row, no scene is lit, because the grid no longer matches a row. That's what's actually playing, which is easier to trust.

## Names

- **Clip name:** optional, up to 16 characters (trimmed; a blank name clears it). A clip with no name shows its pattern, for example `3/8` or `5/7 r2 +1`, the same readout as the rings. A copied clip (+ on an empty slot) keeps the name of the clip it copies, with " 2" added (e.g. "Fast kick 2").
- **Scene name:** optional, up to 16 characters. A scene with no name shows "Scene n".
- **Renaming:** right-click a cell or a scene button and choose **Rename**. A small box opens in the middle of the window: type, then Enter or Save. Esc or Cancel leaves the name as it was. In the Rhythm view, the clip strip's right-click menu gets **Rename** too, and a slot's tooltip shows the name.
- While a name is being typed, Space and the other shortcuts don't fire (that's already the rule for text fields).

## Perform view layout (1280 × 760)

```
            Kick         Snare        Hats         Bass hit      ...  (up to 8 tracks)
            M  S         M  S         M  S         M  S
Scene 1   [Fast kick ] [Backbeat  ] [ 7/12     ] [          ]       [▶ Intro    ]
Scene 2   [Fast kick ] [Rim 5/7   ] [ 7/12     ] [ Wobble   ]       [▶ Verse    ]
...
Scene 8
            ■            ■            ■            ■                [■ Stop all ]
```

- **Column header:** the track's name in its colour, with M and S buttons that work exactly like the track table's (instant, ramped).
- **Cell with a clip:** the clip's name (or pattern), and a mini ring of its pattern in the track's colour.
  - **Playing:** filled in the track colour, with a progress bar through the clip's cycle along the bottom.
  - **Queued:** blinks on the beat until the bar.
  - **Idle:** dim.
- **Empty cell:** an outline only.
- **Right column:** a scene button per row (▶, the name and its key number). A lit scene is amber with dark text, like an active Mute. Underneath it sits Stop all clips.
- **Bottom row:** a ■ per track (stop on the next bar).
- **Sizes:** 8 columns of up to 125 px and 8 rows of up to 62 px, with a 150 px scene column. With the sample browser open and 8 tracks, columns are about 100 px (checked at 1280 × 760) and long names are cut short with "…". They never wrap. The Rhythm lanes panel isn't shown in this view.
- **Fewer than 8 tracks:** only the tracks that exist get columns, and they stay at the 125 px maximum width, not stretched.

## Clicks in the Perform view

The Perform view is for playing, so **a click launches**. That's the opposite of the Rhythm view's clip strip, where a click only selects so you can edit safely.

- **Click a clip:** launch it on the next bar. Clicking a queued clip again keeps it queued.
- **Click an empty cell:** stops that track on the next bar, the same as the ■ under its column (changed by Peet on 2026-12-27; it did nothing at first).
- **Click a scene button:** launch the scene.
- **Right-click a clip:** Rename, or **Edit** (opens the Rhythm view with that track and clip selected). Delete clip was replaced in PR 6 by Remove from scene: clips are deleted only in the Rhythm view.
- **Right-click an empty cell:** New clip (copies the track's playing clip, as + does in the strip), without launching it.
- **Right-click a scene button:** Rename. (Capture playing clips is left for later: see the backlog.)

Everything above goes through `PerformAction`, which gains `LaunchScene(n)`, so a Launchpad can do the same later.

## Keyboard (approved)

In the Perform view only, while no text field has focus:

- **1–8** launch scenes 1 to 8.
- **0** stops all clips.

That's the most fun part for a kid with a keyboard, and the Launchpad will later do the same with its side buttons. The keys do nothing in the other views. They're the only new shortcuts.

## Engine

- New command `LaunchScene { scene: u8 }`. For each track it queues `Clip(scene)` if that slot holds a clip, or `Stop` if it doesn't, all on the same bar (or at once when stopped). Tests cover: every track switches on one bar, empty cells stop, a scene while stopped starts together on Play, and no allocations.
- Nothing else changes in the engine. The lit scene button is worked out in the UI from the `playing` slots it already publishes.

## File format (v4)

- Each clip gets `name: Option<String>`.
- The project gets `scenes: [(name: Option<String>)]`, 8 entries.
- **Migration from v3:** no names, so it sounds and looks the same. An older Mononym refuses a v4 file rather than dropping the names silently, which is the reason for the bump.
- Names are trimmed and cut to 16 characters on load.

## Tests (no audio hardware)

- Engine scene launch, as listed above.
- Lit-scene logic: lit only when the grid matches the row, including empty cells being silent.
- v3 → v4 migration and a round trip with names.
- Copy naming ("Fast kick" → "Fast kick 2" → "Fast kick 3").

## Out of scope

Roll clips (step 3). Changing the number of scenes, or reordering scenes and clips by dragging. A different launch quantisation per scene. Follow actions. Launchpad support itself (its own step, once this is in).

## Decisions (21 December 2026)

1. Clicking an empty cell does nothing. Each track has a ■ under its column. (Changed on 2026-12-27: it stops the track.)
2. Number keys 1–8 launch scenes and 0 stops all clips, in the Perform view only.
3. Capture playing clips is left for later.
