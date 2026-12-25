# Mononym: chord pads

Status: approved by Peet on 2026-12-25, with new parts starting on the next bar. Playing ready-made sequences and making your own are built. The Glass and Strings sounds aren't: they wait until Peet has heard Warm. Where this spec and the app differ, the app is right and this spec should be updated.

## Goal

A new kind of track that plays a chord sequence with a soft, sustained sound. Kids pick a ready-made sequence and hear something good straight away. Later they change it: add a 7th, swap a chord, build their own. Each clip is one sequence, so clip 1 can be the A part and clip 2 the B part, and scenes switch between them in the Perform view.

## The model (same as Rhythm and rolls)

- **A chord track owns its sound and mix:** name, colour, sound, level, mute and solo. Solo is the same shared group.
- **A chord clip is a sequence:** 1 to 8 chords, each lasting ½, 1, 2 or 4 bars, and an optional name. A track has 8 clip slots and plays at most one.
- **Scenes point at chord clips** the way they point at Rhythm and roll clips. Editing a clip changes it in every scene that uses it.
- **One chord track per project** to start with, because rolls can't be added or deleted yet either. The file format allows more.

## Ready-made sequences

All use the notes of C major and A minor, plus a few borrowed ones, so any two work as an A part and a B part. Chords last one bar unless marked.

| Name | Chords |
|---|---|
| Pop anthem | C G Am F |
| Fifties | C Am F G |
| Three chords | C F C G |
| Sad song | Am F C G |
| Spooky stairs | Am G F E |
| Floating | Cmaj7 Fmaj7 (2 bars each) |
| Rock | C Bb F C |
| Jazz walk | Dm7 G7 Cmaj7 (2 bars) |
| Blues | C7 (4 bars) F7 (2) C7 (2) G7 F7 C7 (2) |
| Old canon | C G Am Em F C F G |

**Save clip to this list** adds your own sequence and asks for its name. Right-click one of yours to rename or remove it; the ready-made ones always stay. Your list belongs to the app, like the sample library, so it's there in every project. A clip holds its own copy, so changing the list never changes a project.

## Making your own

Click a chord's card to select it. Its settings are in the row underneath, headed "Change Dm7" or whichever chord it is, so there's no hidden edit mode to find.

- **Add a chord:** seven big pads (C Dm Em F G Am B°) that all fit together, so a child can't pick a wrong one. Click to hear one, double-click to add it to the end. **More** adds any root and kind. A clip holds 8 chords.
- **Kind:** Major, Minor, and under More: Diminished, Sus 2, Sus 4.
- **Add:** 7, Maj 7, 9, 11 and 13 are switches. 7 and Maj 7 replace each other. The rest combine, and the chord's name and notes update as you click.
- **A suspended chord already plays one of them:** 9 is off for Sus 2, and 11 for Sus 4.
- **Length, order and Remove** are in the same row. The last chord can't be removed: deleting the clip does that.
- **You hear what you change.** While the music is stopped, selecting or changing a chord plays it. While it's playing, the change is heard when that chord comes round.
- **Two sevenths, because they sound very different.** C7 is bluesy and Cmaj7 is dreamy.
- **11 on a major chord drops the 3rd.** The two clash badly otherwise. The card shows the notes actually played.

## Voicing

Played as plain stacks, chords jump around, and 9ths and 11ths turn to mud. So the app arranges them:

- The root is a bass note between C2 and B2. The other notes sit between G3 and E5.
- The other notes take the arrangement that moves least from chord to chord, including from the last chord back to the first.
- When a chord has more than four notes, the 5th is left out first. At most six notes sound.

It's a pure function of the sequence, so a clip always sounds the same and the rules can be tested. In a trial, C G Am F became C-E-G, B-D-G, C-E-A, C-F-A over the bass: no upper note moves by more than two semitones.

## Tunings

The sequences are written for 12 notes per octave, but new projects start in 19-EDO, so this matters on day one.

- **Equal tunings:** the root and each interval go to the nearest step separately, then add up. Snapping finished notes instead gives some chords the wrong shape in 19-EDO and 31-EDO (E major's third, for example).
- **It gets better, not worse.** A major third is 14 cents from pure in 12-EDO, 7 in 19-EDO and 1 in 31-EDO. 24-EDO sounds the same as 12-EDO for these chords. A held chord finishes in the old tuning, and the next chord is in the new one.
- **Just major** has only seven notes, so Bb, E major and C7 aren't in it. There, each chord is tuned purely from its own root. Some chord notes will then differ slightly from the same note on a roll (D minor's A by about 22 cents).

## Sound

The existing synth can't make a pad: it attacks in 4 ms, stops in 180 ms, and has no filter. This adds a pad voice with three slightly detuned oscillators, a low-pass filter, a slow attack and a release of about a second, so each chord melts into the next. Louder chords don't come from more notes: the level is scaled by the number playing.

- **Three sounds:** Warm, then Glass and Strings later. Until there's a choice, the view has no Sound menu.
- **Limit:** the output is mono and has no reverb, and reverb is much of what makes a pad sound big. This will sound warm but plain. A master reverb would be the best follow-up, and it would help everything else too.
- **No samples in this version.** Samples don't loop, so they'd run out before a long chord ends.

## Timing

- **Choosing a sequence for a silent track starts it,** on the next bar while playing, so choosing one is enough to hear it.
- A clip launches and stops on the next bar, starts at its first chord, and loops on its own length. Old notes fade with the pad's release, so a stopped pad rings for about a second.
- **Editing the playing clip is heard from the next chord.** The chord that's sounding finishes first, then the sequence carries on from the same place in the list, or from the start if that place is gone.
- Reset restarts chord clips with everything else.
- **Launches land on the next bar** (Peet's choice), even halfway through a sequence. The progress line shows when a sequence is about to finish, so a child can learn to time it.
- **Changing the tempo** stretches a chord that's sounding, so it still reaches the next one. This applies to roll notes too.

## Chords view

A new **Chords** tab between Rolls and Perform, with the clip strip and mix, the sequence as big cards with the playing one filling up in amber, the selected chord's settings, the chord pads, and the sequence list.

- **An empty clip slot** shows only the pads and the list, so choosing something is the first thing you do.
- **Click to hear, double-click to use,** as in the sample browser. Listening isn't recorded, as with samples. It plays over the music if the music is playing, and it waits a third of a second so a double-click doesn't set it off.
- **Putting a sequence over chords that aren't in the list** asks first, because there's no undo yet.
- **A clip takes its sequence's name** unless you've named it yourself. Change its chords and it goes by those instead.
- **To make room for the tab,** the version label shows only the number, with the build on hover.

## Perform view

Chord columns come after the rolls, so existing clip addresses don't change. A cell shows a small bar for each chord, a progress line for the whole sequence while it plays, and its address. Its name shows in the cell when it's wide enough, and its chords on hover. A new clip made here copies the playing one, or is Pop anthem if nothing is playing. Everything else works like a roll column.

## Engine and file format

- **A chord track plays through the roll sequencer,** using one of its 8 lanes (the last one; rolls fill from the first). Launching, scenes, mute, solo and the published state are reused. The app turns each clip into notes.
- **What's new in the engine:** exact pitches instead of tuning steps on chord lanes, clips longer than 64 steps (rolls keep their limit), the "next chord" edit rule, and the pad voice. Nothing new allocates, locks or logs on the audio thread.
- **Format v7** adds chord tracks, storing chords rather than notes. Older projects get an empty chord track, so they sound the same. Scene 1 is set to its clip 1, as on any new track, and that plays once the clip has a sequence.

## Tests

Chord spelling and names, voicing (range, movement, no muddy low notes), every ready-made sequence in every tuning, launch and stop on the bar, edits landing on the next chord, migration from v6, round-trips, and the allocation guard.

## Build order

1. **Play sequences (built):** the pad voice (Warm), voicing, tunings, the ready-made list, clips, scenes and Perform. The kids can use this on its own.
2. **Make your own (built):** the chord editor, chord pads and your saved list.
3. **More sounds:** Glass and Strings, once Peet has heard Warm.

## Out of scope

A key setting (everything is in C major or A minor), choosing inversions by hand, more chord tracks, reverb, copying chords into a roll, and pulsing the pad with a Euclidean pattern. That last one would suit Mononym well and is my pick for what comes after.
