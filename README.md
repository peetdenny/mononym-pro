# Mononym

A desktop sequencer for exploring musical ideas by ear, written in Rust with [egui](https://github.com/emilk/egui).

Mononym is built for learning and play rather than production: a way to get a feel for how a DAW works without the learning curve of a full one. It focuses on two things:

- **Euclidean rhythms:** up to 8 rhythm tracks, each a k-of-n pattern that triggers a sample. The tracks run together in polymeter, so you can hear patterns of different lengths drift apart and line up again.
- **Microtonality:** piano rolls in tunings such as 19-EDO, alongside the usual 12.

You can record what you hear to WAV, and save everything as a project that still opens if the original sample folders move.

## Running it

You need a recent stable Rust toolchain (edition 2024, Rust 1.85 or later).

```sh
cargo run --release -p mononym-app
```

Then choose a folder of samples (WAV, FLAC, MP3, OGG or AIFF) with **Choose folder…**, or drag one onto the window.

Shortcuts: Space plays and stops, R records, and Cmd+N, Cmd+O, Cmd+S and Cmd+Shift+S are new, open, save and save as.

## Layout

| Path | What's there |
| --- | --- |
| `crates/core` | Pure maths with no audio or UI: Euclidean patterns, alignment, tuning systems |
| `crates/engine` | The real-time audio engine (cpal): master clock, sampler, synth, sequencer, recorder |
| `crates/app` | The egui desktop app and the project file format |
| `docs/` | Feature specs and the backlog |
| `CLAUDE.md` | Rules for anyone changing the code, human or agent |

## Development

Before committing:

```sh
cargo fmt
cargo clippy --all-targets
cargo test
```

The rules that must not break, such as keeping the audio callback free of allocation, locks and disk access, are in [CLAUDE.md](CLAUDE.md).

## Licence

Mononym is free software, released under the [GNU General Public License, version 3 or later](LICENSE) (`GPL-3.0-or-later`). You can use, study, change and share it, including commercially, but anyone who distributes a modified version must release its source under the same licence.
