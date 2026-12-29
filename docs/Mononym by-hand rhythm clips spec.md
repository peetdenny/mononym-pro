# Mononym: by-hand rhythm clips spec

Status: approved by Peet on 2026-12-29, and built.

Each Rhythm clip is either Euclidean or By hand, where you click hits on and off. It's for beats that aren't Euclidean, such as ones made from recorded claps and voices. There's no separate tab: by-hand clips use the same tracks, samples, levels and clip slots.

## What you see

A step strip sits under the track table and always shows the selected clip. A switch on it picks Euclidean or By hand.

- **By hand:** big steps you click, or drag across to paint a run of hits (or wipe one). Steps are grouped by beat, and a white outline shows the one playing.
- **Euclidean:** the same strip, thinner and not clickable, so you can see what the numbers make.
- **In the table:** a by-hand clip keeps Steps and Offset. Hits becomes a plain count, and Rotate shows a dash.
- **On the right of the strip:** whether the clip lines up, such as "16 steps, 1 bar" or "7 steps, drifts against the bar". A bar's worth of steps fills the strip's width, so a shorter clip looks shorter.
- **Room at 1280 × 760:** table rows are 44 pixels, and with more than 4 tracks the lanes panel starts shorter. If the table still doesn't fit, it scrolls and the strip stays in view.

## How it works

- **Switching to By hand for the first time** keeps the pattern you were hearing, rotation included.
- **After that the clip remembers both versions.** Switching back returns the Euclidean hits and rotation, and switching again returns your placed hits. Steps and Offset are shared by the two.
- **To start again from a Euclidean pattern,** copy the clip while it's Euclidean. A copy forgets the by-hand version it wasn't playing.
- **An empty slot** offers two buttons in the strip: Copy the playing clip (New Euclidean if none is playing), or Blank by hand. A blank one is exactly one bar: 16 steps on 16ths, 8 on 8ths, 32 on 32nds, 24 on 16th triplets.
- **Changing Steps** never moves a hit. Longer adds empty steps. Shorter hides hits past the end, and they return if you lengthen it again.
- **Perform and the Launchpad** launch by-hand clips like any other. Unnamed ones read "Hand 4/16".
- **New tracks** are called "Track 1" instead of "Euclid 1". Existing names stay.

## Editing while it plays

| Edit | When you hear it |
| --- | --- |
| Click a step | The next time that step comes round |
| Switch Euclidean or By hand | The track's next step 0, with any steps clicked since |
| Steps, Offset, launch, stop | As for any Rhythm clip |

Euclidean Hits wait for step 0, but on a one-bar clip at 120 BPM that can be 2 seconds, which feels broken when clicking in a beat. Piano roll notes work the same way as clicked steps.

## Limits

- **Hits land on steps, never between them.**
- **Step length is shared by every Rhythm track.** Choosing 32nds to place finer hits also doubles the speed of the Euclidean tracks. A step length per track is in the backlog.
- **By hand doesn't force a clip to fit the bar.** A 7-step pattern switched to By hand still drifts.
- **Recorded loops belong on a piano roll.** Rhythm samples ring to their end after Stop or a clip change.

## Engine and file

- `Clip::hand` is an optional 32-bit pattern, played instead of the Euclidean one. Nothing is allocated in the callback.
- `RhythmShared` publishes two words per track, the state and the placed hits. Both carry a revision number and a reader takes them only when the numbers match, so the screen never mixes two updates.
- Format version 10: `by_hand`, and `placed` as text such as `....x..x....x.x.`. Older projects open unchanged, and older versions of Mononym can't open projects saved by this one.

## Left out for now

Louder and quieter hits, shifting a by-hand pattern by scrolling its ring (scrolling does nothing), tapping hits in live, and undo.
