# Mononym: Launchpad Mini (clip grid step 4)

Status: approved by Peet on 2026-12-27 and built. Not yet tried on a real Launchpad: see "To check on the Mac".

## Goal

Plug in the Launchpad Mini MK3 and it becomes the Perform grid: press a pad to launch a clip, press a side button to launch a scene, and the lights show what's really playing. There's nothing to set up.

## What each button does

| On the Launchpad | In Mononym |
|---|---|
| 8 × 8 pads | The Perform grid. Column = track, row = scene, same order as on screen. Pressing a pad launches that clip on the next bar. |
| Right-hand column, top to bottom | Launch scenes 1 to 8 |
| ◀ ▶ | Move one track left or right, when there are more than 8 tracks |
| Session | Play / stop |
| Drums, held | While held, pressing any pad stops that pad's track on the next bar |
| User | Stop all clips |
| ▲ ▼ and Keys | Nothing for now, and unlit |

- **Empty pads do nothing**, as with the mouse, so a stray press can't silence a track. Ableton stops the track instead. Holding Drums is the deliberate way to do that here.
- **Empty scenes do nothing**, as with the mouse.
- **The pads work in every view**, so one person can play while the other edits a pattern. (Keys 1 to 8 stay Perform only, because they're easy to hit by accident.)
- **Pads can't edit, delete, record or save.**
- The printed names (Session, Drums, User) don't match these jobs, but the lights help: Session is green while playing, Drums is red, and User is dim white.

## Lights

| Pad | Light |
|---|---|
| Empty | Off |
| Has a clip | Track colour, dim |
| Playing | Track colour, bright |
| Waiting to start or stop | Blinks on the beat, as on screen |
| Scene button | Dim white if the scene has clips, amber when exactly that scene is playing, off if empty |
| ◀ ▶ | Lit only when there are tracks that way |

- A clip used in several scenes lights in each of those rows, as on screen.
- While Drums is held, the whole column of each playing track turns red and the other pads go dark, so it's clear what a press will stop.
- Lights come from what the engine reports is playing, never from what was pressed.
- LEDs show colours differently from a screen, so the 8 track colours will need one round of adjusting by eye on the real device.

## More than 8 tracks

A new project has 6 columns (3 Rhythm, 2 rolls, 1 chord track), so it fits. Past 8, the pads show 8 columns at a time. The Perform view then draws a thin bracket over the 8 columns the Launchpad is showing.

## Plugging in and out

- The app looks for the Launchpad every couple of seconds, so it can be plugged in at any time.
- When it's connected, a small "Launchpad" label appears in the Perform view.
- Unplugging it never changes the music. The label goes away, and plugging back in restores the lights.
- Every couple of seconds the app asks the device whether it's still in Programmer mode. If not (it was replugged quickly, or another app changed it), the app takes it back and sends every light again.
- On quitting, the app puts the Launchpad back in its normal mode. After a crash, replugging it does the same.
- If another app is using it (such as Ableton), the two will fight over the lights. Close the other app.

## How it's built

- **Presses go through the existing `PerformAction`**, so pads, mouse and keys behave alike. Play / stop uses the same function as Space.
- **MIDI never touches the audio thread.** The `midir` crate (0.11, MIT licence) receives presses on its own thread and passes them to the UI, which wakes up and acts on them.
- The app uses the device's "LPMiniMK3 MIDI" port in Programmer mode, where every pad and button is ours to light in full RGB.
- Only lights that changed are sent.
- A new module, `launchpad.rs`, holds three pure functions: press to action, app state to lights, and lights to MIDI bytes. A thin wrapper around them does the connecting.
- The project format doesn't change.

## To check on the Mac

1. **Window minimised or fully covered.** Presses are handled by the UI, and macOS may pause a hidden window. The music carries on, but pads could stop responding. If they do, launches need a route to the engine that skips the UI. That's a bigger change, so it waits on the result of that test.
2. **An open file dialog** blocks the UI, so presses wait. Any press more than a second old is dropped, so a pile of them can't all fire when the dialog closes.
3. **Noticing the Launchpad when it's plugged in after the app starts.** macOS can be fussy about this.

## Tests

- Without hardware: every pad and button gives the right action, scrolled or not; empty pads and scenes do nothing; holding Drums stops the right track; lights for each state; exact MIDI bytes; old presses are dropped.
- With hardware, by Peet: a short checklist in the pull request covering lights, colours, unplugging, and the three risks above.

## Left out for now

Mute and solo from the pads, editing Euclidean patterns on the pads, playing microtonal notes on the pads, choosing your own button layout, and older Launchpads. The older Mini uses a different protocol and has only red and green lights.

Playing notes on the pads in 19-EDO is the one I'd look at next, since it teaches something the mouse can't.

## Sources

- [Launchpad Mini MK3 programmer's reference](https://static.frigolit.net/files/novation_launchpad_mk3_mini_-_programmers_reference_manual.pdf): ports, Programmer mode, light messages. Its pad-number diagrams weren't readable as text, so the numbers in `launchpad.rs` still need confirming on the device.
- [midir](https://docs.rs/midir)
