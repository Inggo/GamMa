# Decisions

Each entry says what was decided, why, and what was turned down. Add new ones
at the bottom; if a decision is reversed, keep the old entry and add a
"Superseded by" line to it.

## Build GamMa instead of adopting an existing launcher

**Decided:** write a new tool.
**Why:** the setup that matters here is Steam as the launcher, running its own
Proton inside a custom bubblewrap policy, with menu entries for the same
games. No existing project writes Steam shortcuts that wrap Proton in a user's
own sandbox (survey in [Development Process](Development-Process#2-look-for-something-that-already-exists)).
**Turned down:** wLib, the closest match. It would have replaced Steam as the
launcher and Steam's Proton with umu.

## Rust + iced

**Decided:** Rust, with iced 0.14 for the GUI.
**Why:** iced is all Rust code: the UI is message enums and an `update`
function, so the whole project stays in one language. It's mature enough (the
COSMIC desktop uses it) and follows the system light/dark theme by itself.
**Turned down:**
- **Slint**: has a ready-made table and lower default memory, but the UI is
  written in its own markup language, a second language to maintain.
- **egui**: looks like a debug tool.
- **gtk4-rs**: looks out of place on KDE.
- **cxx-qt**: means writing C++ and Rust together.
- **Python + PyQt6** (the first plan): fine technically, but Rust was preferred.

## CPU rendering (tiny-skia)

**Decided:** build iced without wgpu (`default-features = false`, `tiny-skia`
plus the platform features).
**Why:** measured on a development machine, wgpu used 144 MB PSS and tiny-skia
21 MB, for an identical-looking window. The difference is GPU driver code
mapped into the process. Nothing in a list-and-buttons UI needs the GPU. It
also builds faster and the binary is smaller (15 MB stripped).
**Cost:** smooth animation or very large images would be slower. Neither is
planned.

## The filesystem is the only record

**Decided:** no GamMa database or game list. Every scan rebuilds the library
from menu entries, `shortcuts.vdf`, `config.vdf`, the game library and
the save/prefix dirs.
**Why:**
- Other tools, hand edits, and Steam itself change these files. A separate
  list would drift from them.
- With no list, it can't drift: what GamMa shows is what's on disk.
**Cost:** scanning walks a few directories and sums prefix sizes. The slow
parts run in the background ([Two-step scan](#two-step-scan-network-drives-checked-on-demand)).
If libraries ever reach hundreds of games, cache sizes, not the game list.

## Games are grouped by game folder

**Decided:** one game = one game root (`naming::game_root`), holding any
number of launchers.
**Why:** one game can have two Steam shortcuts (its `.exe` and `.sh`) plus a
menu entry. The game folder is what the sandbox makes writable
and what removal deletes, so it's the natural identity.

## `sandbox-game.sh` stays a bash script, embedded and installed by GamMa

**Decided:** the sandbox is a bash script, `scripts/sandbox-game.sh` in the
repo, not Rust code. GamMa compiles it in (`include_str!`, `src/sandbox.rs`)
and writes it to `~/.local/share/gamma/sandbox-game.sh` whenever the copy
there is missing or different: at GUI start, before Add and Sandbox
everything, and before a direct launch. `GAMMA_SANDBOX_SCRIPT` points at a
script the user maintains instead, and GamMa then never writes it.
**Why a separate script:**
- Every Steam shortcut's launch options name it by absolute path, and it
  has to work when GamMa isn't running.
- It's the security boundary, and it's easier to audit as one short script.
**Why embedded:** the binary and the script it relies on always match, there
is no separate install step, and launchers get a stable path under GamMa's
data dir that doesn't depend on where the checkout or binary lives.
**Turned down:** pointing launchers at `<checkout>/scripts/sandbox-game.sh`.
Moving the checkout would break every launcher.
**Moving from an older location:** menu entries whose `Exec=` names another
copy of the script count as not sandboxed, and Sandbox everything rewrites
them. Steam shortcuts are recognised by the script's file name, so they stay
"sandboxed" but keep running the old copy. Replacing the old file with a
symlink to the installed one (`ln -sf ~/.local/share/gamma/sandbox-game.sh
<old path>`) makes every old launcher run the current script.

GamMa and the script must agree on some rules; see
[Sandbox Contract](Sandbox-Contract).

## One codebase for the GUI and the CLI

**Decided:** one Rust library serves `gamma` the GUI and `gamma add|remove|list|leftovers`.
**Why:** two copies of the VDF code and the removal rules would drift.
**Removal rules worth knowing:**
- `remove` deletes the shortcut's Proton setting in `config.vdf` and its
  shader cache along with the shortcut.
- `remove` **keeps** the Proton prefix (`compatdata/<appid>`) unless
  `--purge-saves` is given: it holds the saves of every game played through
  Steam, so it follows the saves rule.
- `remove` has `--keep-folder` (clean up after a game you've already deleted)
  and `--restart-steam`.

## Destructive work is a Plan first

**Decided:** removal and cleanup build an `ops::Plan`, a list of items with
category, size and default tick. Only `Plan::apply` changes anything.
**Why:** the CLI dry run and the GUI checklist are the same object, so what
you review is exactly what runs. Defaults: saves, Wine prefixes and *Proton
prefixes* start unticked, because a "leftover" prefix may hold the saves of a
game you'll come back to. Orphaned prefixes can also
be large, so the list shows their sizes.

**Remove presets:** the Remove dialog has Steam only / Wine only / All
buttons (`Plan::select_side`), which match on item category. Items both
launchers use, meaning the icon (Steam shortcuts can point at it), `game_saves/<game>`
(the sandbox binds it for both kinds of launch) and the game folder, are
ticked only by All, so removing one side never breaks the other. The one
exception: Wine only also ticks the icon when the plan has no Steam shortcut.
Wine only and Steam only **do** tick their own prefix, so they delete saves
kept in that prefix; the list shows sizes and you can untick before deleting.

## Steam must be closed, and the GUI offers to close it

**Decided:** every writer of Steam's files calls `ops::ensure_steam_closed`.
The GUI asks before starting the job ("Close Steam and continue"), then shuts
Steam down, does the work, and starts it again.
**Why:** Steam holds both files in memory and writes them back on exit, which
silently undoes edits. Checking in `ops` as well as the GUI means a front-end
bug can't get past it. Tests turn the check off on their own temp `Env` only.
The header also has a Close/Start Steam button (`Op::CloseSteam` /
`Op::StartSteam`, run through the overlay like any other op): with Steam
closed by hand, a batch of edits skips the per-job close and restart, which
takes up to a minute each time.

## Edit `config.vdf` in place, line by line

**Decided:** find the `CompatToolMapping` block by its indentation and splice
one entry in or out. Every other byte stays as it was.
**Why:** `config.vdf` is thousands of lines of Steam's own state. Re-writing
it from a parsed tree risks changing formatting or escapes Steam relies on.
Regexes would need backreferences, which Rust's `regex` crate doesn't
support, so a small line-based parser does it. A test
proves set-then-remove on the real file gives back the exact original bytes.

## Binary VDF keeps key order and spelling

**Decided:** `vdf::Map` is a `Vec<(String, Value)>`, not a `HashMap`. Lookups
ignore case, and writes keep the existing key spelling.
**Why:** this makes load→save byte-identical, which a test checks against the
real `shortcuts.vdf`. Steam versions disagree on key case (`AppName` vs
`appname`). Non-UTF-8 strings make parsing fail instead of being mangled, so
an unreadable file is never rewritten.

## Untrusted files are parsed inside bubblewrap

**Decided:** `wrestool`, `icotool` and ImageMagick run through
`util::run_sandboxed`: no network, empty home, only a temp dir writable.
**Why:** these are C parsers reading files from untrusted game downloads.

## Deletion guard

**Decided:** every delete goes through `util::remove_path`, which refuses:
- `/`, `/opt`, `/mnt`, `/media`, `$HOME` and its parents
- the game library, and GamMa's own data dirs
- whole drives (`/mnt/X`, `/media/$USER/X`)
- anything less than three path components deep

**Why:** a mistake anywhere upstream (an empty path, a missing exe resolving
to its parent) must not be able to delete a drive. Checking at the last step
covers bugs anywhere else.

## Save backups are tarballs with checked restores

**Decided:** back up `game_saves/<game>`, the Wine prefix's `drive_c/users`,
and each Proton prefix's `steamuser` folder into one `.tar.gz`, stored with
paths relative to `/`. Before restoring, GamMa checks that every member is
under one of *this game's* save locations.
**Why:** this covers where the sandboxed games actually save, without copying
whole multi-GB prefixes. The check stops a swapped or tampered archive from
writing anywhere else.
**Known gap:** games that save inside their own install folder (some Unity
games) aren't covered.

## Progress overlay, animated by the worker

**Decided:** while a job runs, a modal overlay shows the job, its current step,
an indeterminate bar that sweeps back and forth, and elapsed seconds. It
blocks clicks, and it stays up until the rescan after the job has finished.
**Why:** a small status-bar line was easy to miss. Closing Steam alone can
take up to 90 s, and clicking around mid-job could start a second one. The
elapsed time and step text show it hasn't hung.
**How it animates:** iced's `time::every` needs the Tokio or smol executor,
which GamMa doesn't use (it has the plain thread pool). So the job's own
progress stream includes a `Tick` every 80 ms from a helper thread. Ticks only
exist while a job runs, so idle CPU stays at zero. Animating costs about 9% of
one core. iced has no spinner widget; the bar is a row of `FillPortion`
spaces.

## Hidden `--select`, `--demo-busy` and `--open` flags

**Decided:** `gamma --select <name>` opens the GUI with that game selected.
`gamma --demo-busy` runs a fake 12-second job (`Op::Demo`: step messages and
sleeps, nothing changed) to show the progress overlay. `gamma --open
settings|leftovers` opens that dialog after the first scan; `--open artwork`
opens the artwork picker for the selected game.
**Why:** the GUI can be checked from a script (launch, screenshot) without
anyone clicking; there's no input automation on Wayland here. Hidden from
`--help` because they're development aids.

## Game libraries in a plain `key = value` settings file

**Decided:** the folders to scan live in `~/.config/gamma/settings.conf`, one
`library = <dir>` line each, edited from the Settings dialog. No file means
`/opt/games`. Lines that don't parse are skipped with a warning, not
fatal.
**Why:** `sandbox-game.sh` has to compute the same game roots
([Sandbox Contract](Sandbox-Contract)), so it reads the same file. A format
bash can read with one regex keeps the script free of a TOML/JSON parser.
Skipping bad lines (instead of falling back to the default) is what the
bash loop naturally does, so GamMa does the same and both still agree on a
hand-edited file. This is a setting, not game state, so it doesn't conflict
with "no database": games are still derived from disk on every scan.
**Nested libraries:** the deepest library containing the exe wins, so
`/mnt/data` and `/mnt/data/games` can both be listed.

## Leftover appids are explained from Steam's launch log, not SteamDB

**Decided:** for a leftover shortcut appid (prefix, shader cache, artwork,
Proton setting), GamMa shows what it last launched and when, read from
`<steam>/logs/gameprocess_log.txt` and `.previous.txt`. When the appid isn't
there it says "origin unknown".
**Why:** shortcut appids are a CRC of the exe path and name, made locally;
SteamDB and other online services know nothing about them. The log records
the full command line of every launch. Steam keeps only two log files, so
old appids fall out of it.

## Artwork picker: ArFi embedded as an iced component

**Decided:** artwork comes from [ArFi](https://github.com/Inggo/GamMa-ArFi)
(crate `gamma-arfi`, its own repo), a git dependency. A git-ignored `.cargo/config.toml` can `[patch]` it to a
local checkout (`.cargo/config.example.toml`).
GamMa embeds its `ui` component: `Message::Artwork` builds a
`gamma_arfi::Query` from what GamMa already knows (name, game folder, the
shortcut's appid, the user's grid folder, the key from settings), keeps the
`ui::State` in `App::artwork`, and draws it in place of the main view (it
needs about 1100 x 700, more than the 760 px dialogs). After Add, the picker
opens for the new game once the rescan has found it. `gamma add` does no
artwork; it prints a hint instead.
**Apply is an `Op`:** the picker's `Event::Apply(plan)` becomes
`Op::ArtApply`, so writing gets the usual progress overlay and blocks other
clicks; the picker stays open under it and is told the outcome with
`State::applied`. `needs_steam_closed()` is false: Steam reads the grid
folder but never writes it back on exit, unlike `shortcuts.vdf`.
**Picker messages carry an id:** `Message::Arfi(id, msg)`. A picker that is
closed and reopened for another game starts its own generation count at 0,
so late results from the old one would otherwise land in the new one.
**The SteamGridDB key lives only in `settings.conf`** (`steamgriddb_key =
<key>`, set in the Settings dialog; the file is saved 0600). GamMa never
reads `$STEAMGRIDDB_API_KEY`: that variable is only set in interactive shells
(shell rc files), so a menu launch wouldn't see it anyway, and an app shouldn't
pick up secrets it wasn't given. ArFi's library never reads the environment
either; only its own CLI does.
**Turned down:**
- **An external artwork script run in a terminal:** no thumbnails or crop
  previews, and a second toolchain.
- **Spawn the `arfi` window as a separate process:** two windows, and its
  writes wouldn't go through GamMa's overlay and rescan.
- **The picker in a `Modal`:** `ui::State` isn't `Clone`/`Debug`, which
  `Modal` derives, and it doesn't fit the 760 px dialog.
**Cost:** the release binary grows by several MB (ureq with rustls, scraper,
image's JPEG/WebP/GIF/BMP decoders that Cargo's feature unification now
also gives GamMa). iced stays a single 0.14 build because ArFi enables
exactly GamMa's features.

## The menu-entry and icon tag is a setting, default `games`

**Decided:** menu entries for library games are `<slug>.<tag>.desktop` and
GamMa's icons go in `~/.local/share/icons/<tag>`, with `tag = <name>` in
`settings.conf` (Settings dialog) and `games` when unset. The tag is one
word of `a-z`, `0-9` and `-`; bad values are skipped with a warning on load
and refused on save.
**Why:** the suffix used to be a hard-coded library name. A
setting keeps existing setups working (set the old name) without baking a
name into the code.
**Old entries keep working:** `naming::slug_from_desktop` strips any
`.<word>` before `.desktop`, not only the current tag (slugs and tags have no
dots; reverse-DNS names like `org.kde.konsole` have more than one and stay
whole), and menu entries store absolute icon paths. Changing the tag only
renames what's added from then on; nothing is migrated.
**Turned down:** renaming existing entries and moving icons on a tag
change. It would touch Steam shortcuts' icon paths too, for a cosmetic gain.

## Which launchers Add makes is a setting

**Decided:** `add_launchers = both|steam|menu` in `settings.conf` (Settings
dialog, "New games get") sets which of the two checkboxes start ticked in
the Add dialog. For an `.exe` they're labelled "(Wine)" and "(Proton)",
since that's what each one runs the game through. "Add to Steam" / "Add to
app menu" on a game that already has one launcher ignore the setting and
tick the missing one. The CLI ignores it too: `gamma add` makes both unless
told `--no-menu` / `--no-steam`.
**Why:** someone who plays everything through Steam doesn't want a menu
entry (and, on first menu launch, a Wine prefix) for every game, and
unticking it each time is easy to forget. A CLI whose output depends on a
GUI setting would surprise scripts.
**Turned down:** two independent booleans. "Neither" isn't a useful default,
and three named choices fit a single pick list.

## Two-step scan, network drives checked on demand

**Decided:** the scan is split. `scan_quick` builds the game list from
config files only (no game folder touched) and the GUI shows it at once;
`check` fills in each game's `Details` (folder and exes exist, sizes, icon)
on a worker thread, streamed back per game; leftovers come last. Games on a
network mount (from `/proc/self/mounts`) aren't checked in the background:
the GUI checks one when it's opened, `gamma list` only with `--network`. The
GUI's `view` reads `Details` and never touches the disk.
**Why:** one game on a busy network drive (many seconds per directory
listing) could hold the whole list on "Scanning...", because the
scan was one pass that showed nothing until it finished. Worse, the game
list checked every exe on every redraw, so the window could freeze while
hovering or typing whenever a share was slow.
**Details:**
- After a rescan the last details stay on screen until the new ones arrive,
  so the screen doesn't flicker; network games are re-checked only when opened.
- A game that's still unchecked counts as alive for leftovers, so its saves
  are never offered for deletion just because its drive was slow.
- `util::resolve` cleans up network paths lexically instead of
  canonicalising them, which would mean a round trip to the server.
**Turned down:**
- **Timeouts on file checks:** a stat can't be cancelled; it would need a
  thread per check anyway, and a timed-out game would look broken.
- **Caching details between runs:** a database, which GamMa doesn't keep
  ([The filesystem is the only record](#the-filesystem-is-the-only-record)).
**Known gap:** a local symlink into a network mount isn't recognised as
network (detection works on the path alone, so it never touches the file).
