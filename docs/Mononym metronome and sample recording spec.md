# Mononym: metronome and recording your own samples

Status: approved by Peet on 2026-12-29, with a count-in for both kinds of recording. Part 1 (the metronome) is built, and Peet has tried it and likes it; the headphone fix still needs checking. Part 2 (recording a sound) is built, and Peet says it and the count-in work really well. Part 3 (in time) is built. On Peet's MacBook Air its recordings were about 35 ms late, so Check timing was added; that still needs trying on the Mac.

## Goal

Press a button, make a noise, and play it on a track a few seconds later. A metronome helps you record parts that fit the beat.

## Two kinds of sample

Only one kind needs a metronome:

| Kind | Example | What it needs |
|---|---|---|
| **A sound** | A clap, a door, "robot!" | The silence before the noise trimmed off, or every hit sounds late. A count-in says when to go. |
| **In time** | Two bars of beatboxing or shaker | A count-in, an exact length in bars, and a correction for the delay of the sound going out and coming back in. |

A sound is the quicker one for the kids, so it's the default, and it's built before In time.

## Part 1: metronome

- **A metronome button beside Tempo** in the top bar turns it on and off. It's an icon, because the bar is nearly full at 1280 wide. To make room, the word "Tempo" has gone (the number says BPM, and hovering says Tempo), and a long project name is cut short with "…". Its pendulum swings on each beat.
- **It clicks on every beat while the music plays,** with a higher click on the first beat of the bar. It comes from the master clock, so it lands on the same bars as clip launches, and Reset restarts it.
- **You hear it, but it's left out of recordings** made with R, like sample auditions. Solo and mute don't affect it.
- **Right-click the button for its level.** On/off and level belong to the app (`metronome.ron` in its settings folder), not the project, so the project format doesn't change.
- Turning it off lets the current click finish, so it never cuts.

**A bug fixed with it.** The audio library reports when the sound has moved to another output, such as headphones being plugged in, and carried on. Mononym treated that as a lost device and stopped the music with "The sound output was disconnected". It now carries on. This was found by reading the code, so it still needs checking on a Mac: play something through the speakers, then plug in or connect headphones.

## Part 2: record a sound

**Record a sound** is a button at the top of the Samples panel, and opens a small window. It's separate from the red Record button and R, which record what Mononym plays.

1. **Pick the microphone.** The Mac's default input is chosen for you, and a level bar shows it's hearing you.
2. **Press Record, wait for the count-in, make the noise, press Stop.** The count-in is one bar of clicks at the project's tempo, with four large beat lights. It works whether or not the music or the metronome is on, and a **Count-in** switch turns it off. Recording starts after the last click, so the clicks aren't in it. It stops by itself after 60 seconds.
3. **Trim.** The waveform appears with the silence at each end already trimmed. Drag either end to change it, and press ▶ to listen. The new ends get a 5 ms fade so they don't click. Recording really begins 150 ms before the count-in ends, so a sound made a little early isn't lost.
4. **Name it, then Save, or Save and use on Euclid 2** (whichever track is selected). **Try again** throws it away. The window stays open for the next sound.

**Where it goes.** Samples are saved in a `Mononym samples` folder inside your Music folder. The folder is added to the Samples panel the first time, so every project can use them. A project copies the ones it uses into its own `samples/`, as it does now. Saving never overwrites a file; a second "clap" becomes "clap 2".

**Details**

- Files are mono, 32-bit float WAV at the microphone's rate. Mononym plays samples in mono today, so stereo would add nothing.
- Mononym already brings every sample to the same loudness, so a quiet recording gets louder, along with its background noise. The window says when a recording was very quiet or too loud.
- You don't hear yourself through Mononym while recording, because through speakers that would howl.
- The music can keep playing, but the microphone will pick it up unless you wear headphones.
- Closing the window keeps an unsaved recording for when it's opened again. Quitting or a crash loses it.
- Starting, stopping or resetting the music during the count-in cancels it, and the window says so.
- If the music is playing, the count-in ends on a bar line. If less than two beats of the bar are left, it counts another bar.
- If no name is typed, it's called "My sound".

## Part 3: record in time

A choice of **A sound** or **In time** at the top of the same window. In time adds a length of 1, 2 or 4 bars, and always has the count-in.

- **If the music is stopped,** Record counts you in for one bar of clicks, then records exactly that many bars. The music doesn't start.
- **If the music is playing,** the count-in is the rest of this bar, and recording starts on the next one. If less than two beats are left, it waits one more bar.
- **Clicks stop when recording starts,** so the microphone doesn't record them. The beat lights carry on, now red, with "Bar 1 of 2" beside them. A metronome that's on goes quiet too, and comes back afterwards. **Keep clicking (use headphones)** leaves the clicks on.
- **Check timing** measures how late recordings are and corrects the next ones. It plays two bars of clicks, finds them in what the microphone hears, and says what it found. It needs quiet, the speakers (or a headphone held against the microphone) and the music stopped. If the clicks can't be made out, nothing changes and it says so. Each pair of microphone and sound output keeps its own correction, in `recording_delay.ron` in the app's settings folder, and an unchecked pair has none.
- **No trimming by hand,** because the length has to stay exact. The waveform shows the beats instead, so you can see how close you were. Only the first millisecond is faded, so a hit on the first beat keeps its attack. The file name includes the tempo, such as "beatbox 120 BPM".
- Tempo can't be changed while recording in time. Starting, stopping or resetting the music cancels the recording and says so. So does closing the window.
- **Save and use on a roll** puts the sample on it. It goes on the selected roll, or the first one. The roll's root is set to C4, so a note on C4 plays the loop at its own speed. If the selected clip is empty, it also draws one long note there and launches it, so the loop plays straight away. A clip that has notes is left alone, and the window says what to do. A 4-bar loop just fits a roll's 64 steps.

**Why loops go on a roll.** A roll fades its note when you press Stop or change clip. A Rhythm track lets a sample play to its end, so a 4-bar loop would carry on for up to 8 seconds after Stop at 120 BPM. That's right for a cymbal and wrong for a loop.

**A loop fits only the tempo it was recorded at.** At a faster tempo its end is cut off, and at a slower one there's a gap. Stretching audio to fit is a much bigger job, so I'd leave it out.

## Things to know on the Mac

- **macOS asks for permission** the first time. If it's refused, macOS can send silence instead of an error, so the app checks the permission, says how to turn it on, and has a button that opens the right page of System Settings.
- **It will probably ask again after each update.** macOS can't tell that a new version is the same app unless it's signed with a paid Apple Developer ID. When you run it with `cargo run`, the permission should belong to your terminal app instead.
- **Bluetooth headphones sound worse while their own microphone is in use.** Apple documents this. Use the Mac's microphone with them, or wired headphones. Bluetooth delay also makes In time harder.

## How it's built

- **Metronome:** made in the audio callback from the master clock, with no allocation, and mixed in after the point where R captures.
- **Microphone:** its own input stream, open only while the window is. Its callback follows the audio thread rules and passes sound to the window through a lock-free queue. The queue holds more than the longest recording, so a busy window never loses any, and no extra thread is needed. The output callback never waits for it.
- **Count-in:** `count_in.rs` in the engine counts on the audio thread, on the master clock while playing and on its own while stopped. The microphone records from the moment Record is pressed, and the count-in's clicks are cut off afterwards.
- **Lining up:** the audio system stamps both what goes out and what comes in with the time it's heard. The engine publishes when the count-in ends as you hear it, and the recording is cut there afterwards. A simulated microphone hearing the app's own clicks put them within 4 ms of the beat. Real hardware doesn't report all of its delay: on Peet's MacBook Air every click was late by the same 35 ms or so. Check timing measures what's left (`click_delay.rs`), and the cut moves by that much. At least three quarters of the clicks have to agree to within 4 ms, or it isn't believed.
- **Permission:** a usage message in the app's Info.plist, and one small macOS library to ask and check. `cpal`, which we already use, records on Mac and Windows.

## Tests

- **Without hardware:** clicks land on beats and bars, and after Reset; clicks are absent from R recordings; no allocation in either callback; trimming, including a recording that's all silence; exact length in bars at several tempos and sample rates; cutting to the bar from known times; names never overwrite.
- **By Peet, on the Mac:** the permission message, allowed and refused; plugging in headphones while playing; how the click feels. For timing: record two bars In time with Keep clicking on, through the speakers. The recorded clicks should line up with the beat lines after pressing Check timing.

## Order

Three pull requests, one for each part, each usable on its own. Part 3 is last because its timing is the only bit that can't be proved without your Mac.

## Left out for now

Count-in for R and for Record notes, time stretching, stereo, effects, slicing one recording into several samples, finding a recording's pitch for a roll, and a keyboard shortcut.

## Sources

- [Apple: Bluetooth headphones sound quality](https://support.apple.com/en-qa/102217)
- [Apple Developer Forums: permissions and ad-hoc signed apps](https://developer.apple.com/forums/thread/795739)
- [moq-audio's permission code](https://docs.rs/crate/moq-audio/0.0.15/source/src/capture/permission.rs), on a refused microphone giving silence
