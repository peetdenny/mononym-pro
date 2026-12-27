# Mononym

A desktop sequencer for exploring musical ideas by ear, written in Rust with [egui](https://github.com/emilk/egui).

Mononym is built for learning and play rather than production: a way to get a feel for how a DAW works without the learning curve of a full one. It focuses on three things:

- **Euclidean rhythms:** up to 8 rhythm tracks, each a k-of-n pattern that triggers a sample. The tracks run together in polymeter, so you can hear patterns of different lengths drift apart and line up again.
- **Microtonality:** piano rolls in tunings such as 19-EDO, alongside the usual 12.
- **Chords:** ready-made chord sequences, or your own, on a soft pad sound or a sample, to play along with.

You can record what you hear to WAV, and save everything as a project that still opens if the original sample folders move.

## Installing on a Mac

Download the latest `.dmg` from [Releases](https://github.com/peetdenny/mononym-pro/releases), open it and drag **Mononym** onto **Applications**. It runs on Apple Silicon and Intel Macs with macOS 11 or later.

Mononym isn't signed with an Apple Developer ID yet, so the first time you open it macOS says it "could not verify Mononym is free of malware". Click **Done**, then open **System Settings → Privacy & Security**, scroll to Security, and click **Open Anyway** next to Mononym. After that it opens normally. (On macOS 14 or earlier, right-click the app and choose **Open** instead.)

## Trying it on Windows

There's no Windows download on Releases yet. The [Windows build](https://github.com/peetdenny/mononym-pro/actions/workflows/windows.yml) workflow makes a `.zip` for 64-bit Windows 10 and 11, attached to each run (you need to be signed in to GitHub to download it). The notes inside it say how to open the app, which isn't signed.

## Running it from source

You need a recent stable Rust toolchain (edition 2024, Rust 1.85 or later).

```sh
cargo run --release -p mononym-app
```

Then choose a folder of samples (WAV, FLAC, MP3, OGG or AIFF) with **Choose folder…**, or drag one onto the window.

Shortcuts: Space plays and stops, R records, and Cmd+N, Cmd+O, Cmd+S and Cmd+Shift+S are new, open, save and save as. On Windows, use Ctrl instead of Cmd.

## Playing with a Launchpad

Plug in a Novation Launchpad Mini MK3 and its pads become the Perform grid: each column is a track, each row a scene, and the right-hand buttons launch whole scenes. ◀ ▶ move along when there are more than 8 tracks, Session plays and stops, User stops all clips, and pressing an empty pad stops that column's track. If a column has no empty pad, hold Drums and press any pad in it. Close other apps that use the Launchpad, such as Ableton, first.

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

## Cutting a release

Releases are built by GitHub Actions ([`.github/workflows/macos-release.yml`](.github/workflows/macos-release.yml)) when a version tag is pushed:

1. Bump `version` under `[workspace.package]` in `Cargo.toml` (for example to `0.2.0`) and run `cargo build` so `Cargo.lock` picks it up (the release build uses `--locked`, so a stale lock file fails it). Commit and merge that to `main`.
2. Tag the merged commit and push the tag:

   ```sh
   git checkout main && git pull
   git tag v0.2.0
   git push origin v0.2.0
   ```

3. The workflow builds a universal `.dmg`, creates the GitHub Release for the tag and attaches it, with install notes from [`.github/release-notes.md`](.github/release-notes.md) followed by the merged pull requests. It takes about 10 to 15 minutes.

The tag has to match the version in `Cargo.toml`: if you tag `v0.2.0` while `Cargo.toml` says `0.1.0`, the run fails and nothing is published. Delete the tag (`git push origin :v0.2.0 && git tag -d v0.2.0`), fix the version and tag again. The app shows the same version in its corner, with the commit it was built from.

To build the `.dmg` on your own Mac without releasing, run `scripts/package-macos.sh`; it lands in `dist/`. `scripts/package-windows.sh` does the same for the Windows `.zip`, on a Windows PC.

## Licence

Mononym is free software, released under the [GNU General Public License, version 3 or later](LICENSE) (`GPL-3.0-or-later`). You can use, study, change and share it, including commercially, but anyone who distributes a modified version must release its source under the same licence.
