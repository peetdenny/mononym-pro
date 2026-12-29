# Mononym: save and open projects spec

Dec 20, 2026 · @Peet Denny

## Summary and scope

Mononym can save everything on screen as a project and open it again later, sounding exactly the same. A project is a folder holding a settings file and copies of every sample it uses, so it still plays if the original sample folder moves, is deleted, or the project is opened on another computer.

**In scope**

- New, Open, Save, Save As, and Open Recent (last 8 projects)
- Saving all transport, tuning, Rhythm track and piano roll settings
- Copying used samples into the project folder
- Warning about unsaved changes before closing, New or Open
- Autosave to a recovery copy, so a crash loses at most a minute of work
- A file format version, so later versions of Mononym can still open today’s projects

**Out of scope**

- Exporting audio (WAV/MP3) or MIDI
- Undo history
- Sharing or cloud sync

## What gets saved

The rule: anything that changes what you hear, plus the view you were looking at. Playback position is not saved; an opened project starts stopped at step 0.

| Area | Saved |
| --- | --- |
| Transport | Tempo |
| Tuning | The selected tuning (e.g. 19-EDO): its identifier, its full definition (divisions or ratios), its root frequency and its 7-note scale. On open, a valid definition wins over the identifier, so a piece reopens exactly as written even if the built-ins change or it was never one of them; a tuning that isn't a built-in shows in the Tuning menu as its own entry. An invalid definition (0 or more than 72 degrees, ratios outside 1/1 to 2/1 or without 1/1, a root outside 20–2000 Hz) falls back on the identifier, then on 19-EDO |
| Rhythm panel | Step length |
| Scenes | The 8 scene names (optional); what each scene plays is stored on each track |
| Each Rhythm track | Name, colour, 8 clip slots (each empty, or a name, steps, hits, rotation, offset, whether it plays hits placed by hand, and those hits), the clip playing, its clip (or stop) in each scene, sample, level, pitch, mute, solo, and order in the list |
| Each piano roll | Name, colour, voice (a waveform, or `sample`), the roll's sample and its root note (kept while a waveform plays, so switching back finds it), steps, new note length, and every note: start step, length and pitch |
| Samples | A copy of every sample any track or roll uses (see Samples) |
| View | Rhythm or Rolls tab, selected track, size of the lanes panel |

Note pitches are saved the way the app already stores them internally (for example as a tuning degree plus octave), not converted to Hz, so they stay exact.

Don’t save the sample bank’s folder path: banks are just a way to browse. (As built, the sample library's folders live in the app settings, `library.ron` beside `recent.ron`, never in a project; see the sample browser spec.) The project keeps only the samples it actually uses. Each sample carries its original file name and bank name, so the picker can still show “Snap Clean Vinyl 01 · 02. Downtempo Kit”.

Everything above should already be in the app’s model types, which derive serde. Add a top-level `Project` struct that collects them, rather than writing separate serialising code.

## Project folder and file format

A project is a folder whose name ends in `.mononym`. The person picks the name; the app adds the extension.

```
Robot Funk.mononym/
  project.ron          settings, human-readable
  samples/
    Snap Clean Vinyl 01.wav
    Rim Sweet Vinyl 01.wav
  recovery.ron         autosave copy, only while there are unsaved changes
```

- **Format:** RON via `serde` and the `ron` crate, pretty-printed so it can be read and diffed. It starts with `version: 10`. Version 10 added Rhythm clips placed by hand: `by_hand`, and `placed`, the hits as text such as `x..x`. Version 9 added the scale: `scale` in `tuning` holds its 7 degrees, and an empty or unusable one becomes the notes nearest a major scale; `migrate_v8_to_v9` has nothing to change. Versions 7 and 8 added chord tracks and their samples (see the chord specs). Version 6 gave rolls clips, scenes and a mix: each roll has `clips` (8 slots, each a `RollClip` with `name`, `steps` and `notes`), `playing`, `scene_clips`, `level`, `muted` and `soloed`; `migrate_v5_to_v6` turns a roll's notes and steps into clip 1, playing, and puts it in every scene, because rolls used to play whatever scene was launched, so old projects sound the same. The old `steps`/`notes` fields are read but no longer written. Version 5 lets a scene pick any clip: each Rhythm track has `scene_clips` (entry n is its clip slot in scene n, or `None` to stop); `migrate_v4_to_v5` writes out the old rule (scene n plays slot n where there is a clip, and stops the track where there isn't), so old projects play the same. Version 4 added names: each clip's `name` and the project's 8 `scenes` (each with a `name`), all optional; `migrate_v3_to_v4` has nothing to change. Version 3 added Rhythm clips: each track's `clips` (8 slots) and `playing`; `migrate_v2_to_v3` turns a version 2 track's one pattern into clip 1, playing, so it sounds as before, and the old `steps`/`hits`/`rotation`/`offset` fields are read but no longer written. Version 2 added sampled roll voices (`sample` and `root_note` on each roll); `migrate_v1_to_v2` has nothing to change, because the defaults (no sample, root C4) describe a version 1 roll. The bump is there so an older Mononym refuses the file instead of playing sampled rolls as sine.
- **Sample references** in `project.ron` are paths relative to the project folder (`samples/Snap Clean Vinyl 01.wav`), never absolute paths.
- **Safe writes:** write `project.ron.tmp`, flush it, then rename it over `project.ron`. A crash mid-save must never leave a half-written project.
- **Versioning:** when a later version of the format changes, bump `version` and add a `migrate_v1_to_v2` function. Opening an older file migrates it in memory; saving writes the current version. A file with a higher version than the app understands is refused with a message (see Errors), never half-loaded.
- **Missing and unknown fields** are handled on load: missing ones get defaults, unknown ones are ignored (`#[serde(default)]` on new fields), so adding a setting later doesn’t break older files.
- On macOS, register `.mononym` as a document package so Finder shows each project as a single file. If that’s fiddly with the current build setup, leave it for later; a plain folder works.

## Samples

On every save, each sample used by a Rhythm track or a roll voice is copied into the project’s `samples/` folder, unless an identical copy is already there.

- **Which samples:** only those referenced at save time. Samples no longer used are removed from `samples/` when saving, so the folder doesn’t grow forever.
- **Identical files:** compare by content hash (SHA-256), so the same sample used by three tracks is stored once.
- **Name clashes:** two different files with the same name (from different banks) are stored as `Kick.wav` and `Kick (2).wav`.
- **Formats:** copy the file byte for byte; no re-encoding.
- **After loading,** tracks play from the project’s own copies, not the original bank folder.

**Missing samples**

- If a file in `samples/` is missing or unreadable when opening, the project still opens. Affected tracks keep all their settings, stay silent, and show their sample name in a warning colour with “missing”.
- A banner under the top bar says “2 samples are missing” with a **Find samples…** button. It asks for a folder and searches it (and its subfolders) for files with matching names and hashes, then relinks every track it can.
- Saving after relinking copies the found files back into the project.

## Save, open and unsaved changes

**Where the controls live**

- Native menu bar on macOS: **File** with New, Open…, Open Recent ▸, Save, Save As… Use `muda` or the windowing layer’s menu support. If that’s too much for now, put a small “File” dropdown at the left of the top bar with the same items.
- The project name appears in the top bar after “Mononym”, e.g. “Mononym · Robot Funk”, with a dot (●) after it while there are unsaved changes. A new, never-saved project is called “Untitled”.

**Shortcuts** (Cmd on macOS, Ctrl elsewhere)

| Action | Shortcut |
| --- | --- |
| New | Cmd+N |
| Open | Cmd+O |
| Save | Cmd+S |
| Save As | Cmd+Shift+S |

Space still starts and stops playback. Shortcuts must not fire while a text or number field has focus.

**Behaviour**

- **Save** on an Untitled project acts as Save As.
- **Save As** uses a native dialog (`rfd` crate). Ask for a name and a location, then create the `.mononym` folder there.
- **Open** uses a native folder dialog filtered to `.mononym`. Opening stops playback first.
- **Unsaved changes:** before New, Open, Open Recent or quitting with unsaved changes, ask “Save changes to Robot Funk?” with the buttons **Save**, **Don’t save** and **Cancel**.
- **What counts as a change:** anything in the What gets saved table except the View row. Switching tabs doesn’t mark the project as changed.
- **Open Recent** remembers the last 8 projects in the app’s config folder (`directories` crate). It skips any that no longer exist.
- **On launch,** open a new Untitled project, not the last one. (A “reopen last project” setting can come later.)

**Autosave and recovery**

- While there are unsaved changes, write `recovery.ron` every 60 seconds. For an Untitled project, write it in the app’s config folder instead. It’s written safely in the same way as `project.ron`.
- Delete it after a successful Save, or after “Don’t save”.
- If a recovery file is found when opening a project, or on launch for Untitled, ask “Mononym closed before Robot Funk was saved. Restore the unsaved changes?” with **Restore** and **Discard**.

## Errors

Every failure shows a plain message saying what happened and what to do. The app never crashes, and never loses what’s currently open.

| Situation | Message |
| --- | --- |
| Can’t write (disk full, no permission) | “Couldn’t save Robot Funk: the disk is full. Your work is still open; try Save As somewhere else.” |
| File unreadable or corrupt | “Couldn’t open Robot Funk: project.ron is damaged (line 42).” Keep the current project open. |
| Newer format than the app | “Robot Funk was saved by a newer version of Mononym. Update Mononym to open it.” |
| Samples missing | Opens anyway; banner as described in Samples |

## Acceptance criteria

- [ ] **Round trip:** a unit test builds a project with 8 Rhythm tracks and 2 rolls with notes, saves it, loads it, and checks the loaded `Project` equals the original.
- [ ] Saving, quitting, relaunching and opening a project plays back identically: same patterns, samples, levels, pitches, tempo, tuning and roll notes.
- [ ] A saved project still plays with every sample after its folder is moved elsewhere and the original sample bank folder is renamed.
- [ ] Deleting one file from `samples/` and opening the project shows the missing banner; Find samples… pointed at the bank relinks it.
- [ ] Killing the app during a save leaves the previous `project.ron` intact.
- [ ] Making a change, waiting 60 seconds, then force-quitting offers to restore the change on the next open.
- [ ] Cmd+S doesn’t fire while typing in a number field.
- [ ] Quitting with unsaved changes asks first; Cancel keeps the app open.

## Future versions

- Export the current cycle or N bars to WAV
- Export piano rolls as MIDI
- “Reopen last project on launch” setting
- Project thumbnails in Open Recent, showing the rings
