# AGENTS.md

Guidance for coding agents working in this repository.

## Commands

```sh
cargo build                     # debug
cargo build --release           # what the app-menu entry should run (stripped, ~15 MB)
cargo test                      # all tests; they build fake Steam installs in temp dirs
cargo clippy --all-targets      # must stay warning-free
./target/release/gamma list     # quick check of the scan against the real machine (read-only)
scripts/install-desktop.sh      # build release and (re)write the app-menu entry
./target/release/gamma --select "<part of a game name>"   # GUI with a game preselected (hidden flag, for screenshots)
./target/release/gamma --demo-busy         # GUI running a fake 12 s task: shows the progress overlay
./target/release/gamma --open settings     # GUI with a dialog open (settings|leftovers|artwork|remove), for screenshots
./target/release/gamma --select "<part of a game name>" --open artwork   # the artwork picker (ArFi) for that game; searches online
```

There is no formatter config; keep the existing style (long lines are fine, ~120 cols).

## Architecture in one paragraph

`src/lib.rs` is the core (no GUI types): `library::scan` builds the game list
from the filesystem; `ops` changes things (add, remove plans, manage);
`steam`/`vdf`/`compat`/`desktop` read and write the files those touch. `src/cli.rs`
and `src/gui/` are thin front ends over it. Read `wiki/Architecture.md` before
moving code between modules, and `wiki/Decisions.md` before reversing a design
choice.

## Rules that are easy to break

- **No database.** Game state is derived from disk on every scan. Don't add a
  cache or a GamMa-owned list of games; see `wiki/Decisions.md`.
- **`naming::game_root` / `save_name` must match `scripts/sandbox-game.sh`.**
  The sandbox computes the same folders independently, from the same library
  list in `~/.config/gamma/settings.conf`. Change one (or the file format),
  change both; see `wiki/Sandbox-Contract.md`.
- **The sandbox script is embedded** (`include_str!` in `src/sandbox.rs`) and
  installed to `~/.local/share/gamma/sandbox-game.sh` by `sandbox::install`.
  Edit `scripts/sandbox-game.sh`, never the installed copy. Anything new that
  writes a launcher or runs the script calls `sandbox::install` first.
- **The app-menu entry is `data/gamma.desktop`**, installed by
  `scripts/install-desktop.sh` (it fills in the checkout path).
- **Never write Steam files while Steam runs.** Every writer of `shortcuts.vdf`
  or `config.vdf` calls `ops::ensure_steam_closed` first. Tests disable it with
  `env.guard_steam = false` on their own temp Env, never globally.
- **Every delete goes through `util::remove_path`** (which calls
  `check_deletable`). Don't call `fs::remove_*` directly on user paths.
- **Destructive work is a `Plan` first.** The CLI prints it as a dry run, the GUI
  shows it as a checklist. Don't add a delete path that skips this.
- **Untrusted game files are parsed inside bubblewrap** (`util::run_sandboxed`):
  wrestool, icotool, ImageMagick. Keep it that way for any new parser.
- **`shortcuts.vdf` must round-trip byte for byte.** `vdf::tests::roundtrip_real_files`
  checks it against the real files (read-only); keep that test passing.
- **Tests never touch the real machine's files** except read-only round-trip
  checks. Build an `Env::new(tmp/home, tmp/games)`.
- The GUI renders with tiny-skia (CPU), not wgpu, on purpose (about 21 MB
  instead of 140 MB). Don't re-enable iced's default features.
- **The GUI's `view` never touches the disk.** File facts come from
  `library::Details`, filled by `library::check` on a worker thread. Anything
  that reads a game folder from `update` (where a network drive can block for
  seconds) goes through `gui::blocking`. Don't stat or canonicalise paths on
  network mounts in the quick scan (`util::on_network`).
- Anything slow that changes the disk is an `Op` started through `App::start`,
  so it gets the progress overlay and blocks other clicks. Report phases
  through the `step` callback.
- The user commits everything themselves: never run `git commit`.

## Docs

`wiki/` is the developer documentation, written as a GitHub wiki (page links are
`[Text](Page-Name)` without `.md`). When you make a decision worth remembering,
add it to `wiki/Decisions.md`; when you change behaviour visible to the user,
update `README.md`.
