# Architecture

```
            ┌──────────── gamma (binary) ────────────┐
            │  main.rs ── no args ──> gui/ (iced)     │
            │          └─ subcommand ─> cli.rs        │
            └───────────────┬─────────────────────────┘
                            │ uses
            ┌───────────────▼──── gamma (library) ────┐
            │ library::scan ──> Library { games, leftovers }
            │ ops::{add, remove_plan, leftovers_plan, rename, set_proton,
            │       set_icon, sandbox_all}  ──> Plan::apply
            │ saves::{create, restore, wipe}   launch::{sandboxed, via_steam}
            │                                                    │
            │ steam vdf compat desktop icon naming sandbox util env
            └──────────────────────────────────────────────┘
                            │ reads/writes
     ~/.local/share/applications   <steam>/userdata/*/config/shortcuts.vdf
     ~/.local/share/icons/<tag>       <steam>/config/config.vdf
     ~/.local/share/game_saves|game_prefixes   <libraries>   grid/
     ~/.config/gamma/settings.conf   <steam>/logs/gameprocess_log*.txt (read)

            gui/ ── embeds ──> gamma_arfi::ui (artwork picker, git dependency)
                               gamma_arfi::apply ──> grid/<appid>*.png, ~/.cache/arfi
```

The library has no GUI types and the front ends have no logic of their own.
Anything a button does, a CLI command or a test can do too.

## Modules

| Module | Role |
| --- | --- |
| `env` | `Env`: every path GamMa uses. `Env::detect()` for the real machine (libraries from the settings file), `Env::new(home, library)` for tests. Nothing else hard-codes `$HOME`. `library_roots()` gives the resolved library list every comparison uses. |
| `settings` | `settings.conf`: parse (lenient, like the bash side), validate, save (0600). The game libraries, the tag, the SteamGridDB key and `add_launchers` (what Add starts with ticked). |
| `util` | Path resolving (`resolve` works for paths that don't exist), the deletion guard, atomic writes, backups, sizes, `run_sandboxed`, detached spawning |
| `naming` | Game root, save-folder name, display name, slug, menu file name. Must match `sandbox-game.sh` ([Sandbox Contract](Sandbox-Contract)). |
| `vdf` | Binary KeyValues codec for `shortcuts.vdf` (order-preserving) |
| `compat` | Line-based read/set/remove of `CompatToolMapping` in text `config.vdf` |
| `steam` | Steam install and users, `ShortcutsFile` (load, upsert, remove, save), Proton tools, artwork files, appids, the `Sandbox` classifier, closing and starting Steam, `launch_history` (what each appid last ran, from Steam's logs) |
| `desktop` | `.desktop` parsing (both escaping levels of `Exec=`), writing, in-place key edits |
| `icon` | Extract and convert icons (sandboxed tools), find displayable icons, including in icon themes |
| `library` | `scan()`: builds `Game`s and `Leftover`s from all the above; `exe_candidates()`; `root_changes()` for the Settings preview |
| `ops` | Every change: `Plan`/`Item`/`Step`, `add`, `remove_plan`, `leftovers_plan`, and the manage operations |
| `saves` | Backup, list, checked restore, wipe |
| `launch` | Start games (sandbox or Steam) |
| `sandbox` | `scripts/sandbox-game.sh`, embedded; `install()` writes it to `~/.local/share/gamma/` when missing or different |
| `cli` (bin) | clap definitions, prompts, the Steam close/restart dance for the terminal |
| `gui` (bin) | iced app: `mod.rs` state and update, `view.rs` layout. Embeds ArFi's picker. |

Artwork is not in this crate: it's [ArFi](https://github.com/Inggo/GamMa-ArFi),
the `gamma-arfi` dependency (a git dependency, its own repo with its own
wiki; `.cargo/config.example.toml` shows how to build against a local checkout). GamMa only uses
its `Query`, `Source`, `Plan`, `apply` and the `ui` component.

## How a scan works

Two steps, so one slow disk can't hold up the list. `library::scan_quick(env)`
reads only GamMa's, the menu's and Steam's own files and never touches a
game's folder (steps 1 to 4). `library::check(env, game)` then looks at one
game on disk and returns its `Details`, and `library::find_leftovers` runs
last (step 5). `library::scan(env)` does all of it in one go for the CLI and
tests. The GUI shows the quick list at once and streams the rest in from a
worker thread ([The GUI loop](#the-gui-loop)).

Games whose folder is on a network mount (`util::on_network`, from
`/proc/self/mounts`: NFS, SMB/CIFS, sshfs, ...) are never checked in the
background. The GUI checks one when it's selected, and `gamma list` only with
`--network`. `util::resolve` doesn't canonicalise network paths either (it
cleans them up lexically), and libraries on a network mount are listed by
`network_library_games` in the background pass, not by the quick scan.

1. Read every `shortcuts.vdf` (every user, every Steam root). Each shortcut
   becomes a `Launcher`, with its sandbox status judged from its launch
   options.
2. Read every menu entry, skipping Steam's own `steam://` entries.
   - If `Exec` starts with the sandbox script, its second argument is the exe.
   - Other entries count only if they point into a game root already found,
     or into a library. That catches unsandboxed entries for known games
     without pulling in every app on the system.
3. Add every subfolder of every local library (except nested libraries), so
   folders that aren't set up yet still show.
4. Group launchers by `naming::game_root(exe)`. Then attach the Proton mapping
   per appid (from `config.vdf`) and the artwork files. `check` adds the rest:
   whether the folder and each exe exist, the save and prefix folders with
   their sizes, the best icon, whether there's a launch log.
5. Find leftovers (a game that's still unchecked counts as alive, so its data
   is never offered for deletion):
   - save folders and prefixes whose name matches no live game
   - unused GamMa icons
   - grid art, compatdata, shader cache and Proton settings for shortcut-range
     appids (top bit set) that no shortcut has any more, each labelled with
     the exe that appid last launched according to Steam's
     `gameprocess_log`

   Store appids are never touched.

## How a change works

```
front end ── builds ──> AddOptions / Plan / Op
          ── checks ──> steam running? (GUI asks, CLI prompts or --restart-steam)
          ── calls  ──> ops::* (which re-checks ensure_steam_closed)
          ── then   ──> rescan
```

Writes to Steam files always follow the same steps:

1. load
2. change in memory
3. `util::backup_file` (`<file>.bak-YYYYmmdd-HHMMSS`)
4. `util::write_atomic` (write a temp file, then rename it over the original)

## The GUI loop

This is iced's Elm-style loop:

- `App` holds the state.
- `view(&App)` is a pure function that returns widgets.
- `update(&mut App, Message)` changes the state and may return a `Task`.

**`view` never touches the disk.** Anything it shows about files (does the
exe exist, folder sizes, icon, is there a launch log) comes from the game's
`Details`; while those are missing it says "Checking...". A stat in `view`
runs on every redraw and freezes the window whenever a drive is slow.

Scans and file pickers run on a worker thread through `gui::blocking`, which
converts a panic into an error message instead of a crash. So do the Remove
plan (it sizes every folder it lists) and the Add dialog's search of the game
folder. A scan goes:

```
Rescan ─> blocking(scan_quick) ─> Scanned(lib): list on screen, last details kept until new ones arrive
  ─> check_in_background: worker thread, results tagged with scan_gen (older ones dropped,
     and a pass stops early once a newer scan starts)
       Detail::Game(root, details)  per local game
       Detail::Found(games)         folders in network libraries
       Detail::Leftovers(list)      details_done = true; Leftovers button enabled
  ─> check_selected: a selected, unchecked network game ─> blocking(check) ─> Checked(root, details)
```

Every disk-changing action is an `Op` variant, run by `App::start`:

```
button ─> Message::Run(Op)
           ├─ Op::needs_steam_closed() && Steam running ─> Modal::SteamClose(op)
           │                                    "Close Steam and continue" ─> start(op, restart=true)
           └─ else ─> start(op, restart=false)

start: busy = Busy { label, step, started, tick }; returns Task::run(progress stream)
  worker thread: Step("Closing Steam") [shutdown]; Step("Working") op.execute(env, step); [start Steam]; Done(result)
  ticker thread: Tick every 80 ms until the worker is done
Progress(Step)  -> busy.step = ...           (overlay text)
Progress(Tick)  -> busy.tick += 1            (bar animation)
Progress(Done)  -> status line = result; busy.finishing; rescan
Scanned         -> if finishing: busy = None (overlay closes only once the new state is on screen)
```

While `busy` is set, the overlay sits over everything, including dialogs, and
swallows clicks, so a second job can't start halfway through the first.
`Op::execute` takes a `step` callback; use it for any job with more than one
slow phase.

Dialogs are one `Option<Modal>`, drawn by stacking an opaque layer over the
main view. Clicking the dim backdrop closes the dialog.

## The artwork picker

ArFi's `ui::State` isn't `Clone`, so it's kept in its own field,
`App::artwork: Option<Artwork>` (`id`, game name, state), not in `Modal`.
While it's set, `view` draws the picker instead of the header, list and
details; the busy overlay still stacks on top.

```
Find artwork ─> Message::Artwork { appid } ─> open_artwork: Query { name, local_paths: [root],
                  appid, grid_dir: steam::grid_dir(user), sgdb_key: env.steamgriddb_key,
                  search: Source::SEARCHABLE } ─> ui::State::new ─> task.map(Message::Arfi(id, _))
Message::Arfi(id, m) ─> state.update(m) ─> (task, event)     (stale ids are dropped)
  Event::Close        ─> artwork = None (dropping the state cancels its workers)
  Event::Apply(plan)  ─> Run(Op::ArtApply { plan, game })    busy.after = After::ArtApplied
Progress(Done(r))     ─> state.applied(r) (shows the outcome, reloads the current art); rescan
```

After `Op::Add` with "Find artwork after" ticked, `busy.after` is
`After::OpenArtwork { root, exe }`; on success it queues
`Message::OpenArtwork` in `open_after_scan`, so the picker opens once the
rescan has found the new shortcut. `--open artwork` uses the same message
for the `--select`ed game.

Adding a feature normally means:

1. a function in `ops` (with a test)
2. an `Op` variant, with its `label`, `needs_steam_closed` and `execute`
3. a `Message` and a button in `view.rs`
4. optionally a CLI subcommand
