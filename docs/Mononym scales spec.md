# Mononym: scales

Status: approved by Peet on 2026-12-27, with rows outside the scale dimmed, and built.

## The idea

Pick a tuning such as 19-EDO, then pick the 7 of its notes you want to play. Those 7 sit on the white keys of the MIDI keyboard. C is the first note, octaves line up, and every note in the scale can be reached. Black keys stay silent.

This is better than "Like a piano" alone, where 7 of the 19 notes can't be reached and nothing tells you which.

## How it works

- **A Scale button at the top of the Rolls view** opens a ring with a dot for every note in the tuning, placed by pitch. The scale's 7 notes are filled in and named after the white keys that play them. The button isn't beside Tuning because the top bar has no room at 1280 × 760.
- **Click a dot and the nearest note moves to it.** The first note never moves.
- **It starts on the 7 notes nearest a major scale,** so the white keys sound familiar straight away. In 19-EDO those are steps 0, 3, 6, 8, 11, 14 and 17. Moving one dot and hearing the tune change is the lesson.
- **A third Keys setting, "Scale",** puts the 7 notes on the white keys. The other two stay for playing outside the scale. Clicking a dot with a keyboard plugged in switches Keys to Scale, so the keys play the notes you just chose.
- **Always 7 notes,** so there's never a white key with no note. 5-note or 9-note scales wouldn't fit the white keys, so they're left out.
- **Back to nearest major** undoes your changes.
- **Changing tuning** starts again from its nearest-major scale. Just major already has exactly 7 notes, so its white keys simply play them.
- **Notes already in a clip never change.** The scale decides what's easy to play, not what's allowed.

## In the piano roll

Rows outside the scale are dimmed, so you see where the scale sits among all the notes. They can still be clicked, and notes on them play as usual.

A tuning with fewer than 7 notes, which only a project file can bring in, has no scale. The button is hidden and the Scale setting plays like a piano.

## What gets saved

The scale is part of the piece, so it's saved in the project. That made the project format version 9. Older projects open with the nearest-major scale, and older versions of Mononym can't open projects saved by this one.

## Left out for now

Chord tracks following the scale, named scales and modes, and different scales for different rolls.
