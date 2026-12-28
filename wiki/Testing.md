# Testing

```sh
cargo test                     # 50 tests, about 0.1 s
cargo clippy --all-targets     # kept at zero warnings
```

## Ground rules

- Tests build a fake machine in a temp dir with
  `Env::new(tmp/home, tmp/games)`: a library folder, menu entries, and a
  Steam root with `config.vdf` and a user's `shortcuts.vdf`.
- Tests that edit Steam files set `env.guard_steam = false` on **their own**
  `Env`, so they run while the real Steam is open.
- Only two tests look at the real machine, and both are read-only:
  - `vdf::tests::roundtrip_real_files`: every real `shortcuts.vdf` loads and
    dumps back byte-identical
  - `compat::tests::real_config_untouched_by_set_remove`: setting and then
    removing an unused appid in the real `config.vdf` text gives back the
    exact original

## What's covered

| Area | Tests |
| --- | --- |
| Binary VDF | synthetic round trip, case-insensitive keys keep their spelling, garbage rejected, real files round-trip |
| `config.vdf` | read, add, replace, remove, set-after-remove reproduces the original, missing block |
| Shortcuts | add → update (no duplicate) → remove; appid matches Steam's own formula; art file matching (`123` vs `1234`) |
| Menu entries | `Exec=` quoting round trip (spaces, quotes, `\`, `%`, `$`, backticks, empty), both quoting styles in use here, in-place key edit keeps other groups |
| Naming | library and non-library roots, several and nested libraries (deepest wins, order doesn't matter), display names, slugs |
| Sandbox script | installed when missing or changed, left alone when current or user-managed, embedded copy has the library rule |
| Settings | parse/write round trip, bad lines skipped with warnings, missing file is the default, empty list stays empty, too-broad or duplicate libraries refused, `tag` default/override (bad values warned and refused), `steamgriddb_key` round trip (blank = none, spaces refused), `add_launchers` values round trip (bad value warned, default kept) and the file saved 0600 even over a 0644 one |
| Steam logs | launch-log parsing: Proton and native launches, quoted paths with spaces, latest launch wins |
| Library | launchers grouped by root, sandbox classification, missing-Proton warning, leftovers found but store artwork ignored, leftover origin from the launch log (and "unknown"), a second and a nested library, `root_changes`, exe candidates |
| Ops | full lifecycle: add → scan → rename → re-add (updates) → remove, saves kept unless asked; validation; launch-option quoting |
| Saves | backup → wipe → restore; restore refuses an archive with foreign paths |
| Network mounts | `/proc/self/mounts` parsing: network types picked, `\040` escapes, local types ignored |
| Safety | deletion guard refuses `/`, `/opt`, a drive, `$HOME`, the library and data roots |

## Checked by hand

These depend on real tools or a display, so they're checked by running the
app:

- **Icon extraction** needs the real `wrestool`/`icotool`/`magick` inside
  bwrap. Check with Add or "Re-extract icon" on a game.
- **The GUI:**

  ```sh
  ./target/release/gamma --select "<part of a game name>" &
  sleep 4
  spectacle -b -n -a -o /tmp/shot.png
  ```

  `gamma --demo-busy` shows the progress overlay for about 12 seconds
  without changing anything. `gamma --open settings` / `--open leftovers`
  opens that dialog; `--select <name> --open artwork` opens the artwork
  picker (it searches online, and nothing is written unless Apply is
  confirmed).

  KDE's focus-stealing prevention leaves the new window behind the terminal,
  so `-a` would capture the wrong window. Raise it first with a throwaway
  KWin script (don't keep full-screen captures: they show other windows):

  ```sh
  echo 'for (const w of workspace.windowList()) if (w.resourceClass == "gamma") workspace.activeWindow = w;' > /tmp/raise.js
  qdbus6 org.kde.KWin /Scripting org.kde.kwin.Scripting.loadScript /tmp/raise.js gamma-raise
  qdbus6 org.kde.KWin /Scripting org.kde.kwin.Scripting.start
  qdbus6 org.kde.KWin /Scripting org.kde.kwin.Scripting.unloadScript gamma-raise
  spectacle -b -n -a -o /tmp/shot.png
  ```
- **The bash side of the library rule:** `scripts/sandbox-game.sh` can't be unit
  tested from Rust. To check it, cut out the block from `GAMMA_SETTINGS=` to
  the `GAME_ROOT="$LIBRARY/$GAME_NAME"` line, then source it with a temp
  `XDG_CONFIG_HOME` and different `GAME_DIR` values. Compare the results
  with `naming::tests`.
- **Memory:** read `Pss:` from `/proc/<pid>/smaps_rollup`, about 21 MB with
  tiny-skia.
- **Closing and restarting Steam** really closes your Steam. Do it on purpose.
