# Mononym: chords played with a sample

Status: built. Peet asked for it on 2026-12-25. Holding steady samples, rather than always letting them ring out, was Claude's choice and Peet hasn't confirmed it. Hold hasn't been judged by ear on real samples yet.

## Goal

A chord track can play its chords with any sample from the Samples panel: a voice saying "aah", a guitar note, a bottle being blown. Each note of the chord plays the same sample at a different speed, as a sampled roll does.

## Choosing the sample

- The Chords view has a **Sound** menu: **Warm** or **Sample**. Sample shows a second row with the usual sample menu, **Root** and **Hold**. Until a sample is chosen, Warm keeps playing.
- Double-clicking a sample in the Samples panel, or dropping it on the chords, also chooses it.
- The sound belongs to the track, so all 8 clips and every scene use it. Switching back to Warm keeps the sample for later.
- Listening to a chord or a sequence plays it with the chosen sound.

## The main problem: chords last longer than samples

A chord lasts up to 4 bars, which is 8 seconds at 120 BPM. Most samples are shorter. The pitch also changes the length: a note an octave up runs out in half the time, so the top of a chord would go quiet before the bottom.

**So Mononym holds the sounds that can be held, and lets the others ring out.**

- **Hold on:** the sample plays its start once, then its steady middle repeats until the chord ends. The end of the repeat is blended into its beginning, so there's no click. When the chord ends it fades over about a second into the next one, like Warm.
- **Hold off:** the sample plays once and rings out, or fades the same way if the chord ends first.
- **Mononym picks for you** when you choose a sample: Hold is on if the sound stays strong through its middle (a voice, organ or bowed string), and off if it dies away (a piano, pluck or drum). A **Hold** switch changes it.

Holding everything would be simpler, but a dying sound that repeats pulses audibly. Letting everything ring out leaves long chords silent. Stretching the sample without changing its pitch would keep notes the same length, but it's far more work, smears the sound, and still wouldn't make a pluck last.

**What to expect:** a repeat shorter than about half a second can sound like a flutter, and high notes repeat faster than low ones. Samples of a second or more should work best. Sounds under 0.4 seconds start with Hold off, and very short ones have nothing to repeat even with it on.

## Getting the root right

If the root is wrong, the whole chord track is out of tune with the rolls. A child won't know a sample's root, and a guess of C4 is usually wrong.

- When you choose a sample, Mononym **works out its pitch** and sets Root to match, including the cents it's off by. In an app about tuning, 30 cents matters.
- If it can't find a clear pitch (drums, noise, a whole chord), Root is set to C4 and a message says so. You can always set it yourself.
- Rolls keep their current behaviour. The same detection would help them, as a follow-up.

## Limits

- **One sample covers the whole range,** from C2 to E5. A sample recorded near C4 will sound slow and dark in the bass and a little chipmunky at the top. Using several samples across the range is a later feature.
- **Single notes work best.** A sample that's already a chord plays that whole chord on every note.

## Engine and file format

- Where to repeat is worked out when the sample is chosen or a project opens, off the audio thread (`analysis.rs`). The end of the repeat moves up to 20 ms to line up with its start. The audio thread blends the two as it plays, so it never allocates or waits, and the sample itself isn't changed for the Rhythm tracks and rolls that share it.
- The sampler has notes that hold and fade slowly, played at the exact pitches chord tracks already use. Edits, launches, mute, solo, level and tempo work as they do now.
- **Format v8** adds the sample, root and Hold to a chord track. Older projects stay on Warm. The sample is copied into the project like any other. If it goes missing, the track is silent and it's listed in the missing-samples banner.

## Tests

The repeat has no jump in it, Hold is picked correctly for steady and dying sounds, pitch detection (steady tones, off by some cents, noise), a held note outlasting its sample at every pitch, migration from v7, round-trips, and no allocation on the audio thread.

## Out of scope

Several samples across the range, setting the repeat by hand, replaying a dying sound on every bar, and stretching without changing pitch.
