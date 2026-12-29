# Mononym: sample browser spec

Written after the feature was built, to describe what it does. It replaced the project-wide bank menu and "Choose folder…".

## Library

- The library is a list of folders that belongs to the person, not to a project. It is saved in the app settings (`library.ron` in Mononym's config folder, with whether the browser was open), so every project sees the same folders.
- **Add folder…** in the browser, or dropping a folder on the window, adds one. Dropping audio files adds the folders they're in. Adding a folder already covered by another does nothing, and adding a parent replaces the folders inside it.
- **×** on a folder removes it from the library. The files stay where they are.
- A folder that can't be read (a drive unplugged) shows as "Name (not found)" in amber, with ×.
- Folders are scanned when the app starts, when one is added or removed, and on **Refresh**. A scan goes 8 folders deep, skips hidden files and folders, lists only files Mononym can decode, leaves out folders with no samples anywhere inside, and stops after 20,000 files.

## Browser panel

- **Samples** in the top bar shows or hides it, in both views. It sits on the right, 240 px wide by default and resizable up to 420 px. It's open on first run.
- With it open in Rhythm view, the track table keeps its width and the rings shrink into what's left. The "scroll a ring to rotate it" hint hides when there's no room. Nothing clips at 1280 × 760.
- Each library folder is a tree, open at the top level with its sample count, and subfolders start closed. File names drop the prefix every file in their folder shares, so a pack's long names stay readable. Hovering shows the full name.
- **Search** matches files whose names contain every word typed, ignoring case, across the whole library. It shows at most 200 results, each with its folder on hover.
- A line under the title says where a double-click goes: "Double-click or drag to use on Euclid 2", in the track's colour, or asks you to select a track or roll first.

- **Record a sound** at the top makes a sample with the microphone (see the metronome and sample recording spec). Recorded sounds go in a `Mononym samples` folder, where names are always shown in full.

## Choosing a sample

- **Click** a file to hear it (see Audition in the piano roll sampler spec). Clicking never changes what a track plays, so browsing mid-performance is safe.
- **Double-click** a file to give it to the selected track: the selected Rhythm track in Rhythm view, or the selected roll in Rolls view. Pressing anywhere on a Rhythm row or a roll selects it; the selected roll's name is highlighted in its colour.
- **Drag** a file onto a Rhythm row or a roll to give it to that one, and select it. A roll outlines in its colour while a sample is over it. A roll that gets a sample switches its voice to Sample.
- A track's sample menu lists None, the samples already in the project (each with ▶), and **Browse…**, which selects that track and opens the browser.
- Each track keeps its own sample wherever it came from. The project copies used samples in when saved, as before.
- A track's menu shows a library sample by the same short name the browser uses, for as long as the app is open; after reopening a project it shows the sample's name.
