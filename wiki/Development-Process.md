# Development Process

GamMa was built with Claude Code. This page records the order things happened in and
what each step found, so later changes can be weighed against it.

## 1. Start from the sandbox

The starting point was the bubblewrap launcher, now `scripts/sandbox-game.sh`:
it runs a game natively, through Wine, or as Steam + Proton (`%command%`).
Setting a game up for it meant an icon, a `.desktop` entry, a Steam shortcut
with the sandbox as its launch option and a Proton setting; taking one down
meant finding every trace of it again. The plan: put that logic in a real
library, with a GUI and a CLI on top.

## 2. Look for something that already exists

Searches covered sandboxed Linux game launchers, tools that add non-Steam
shortcuts, and the bubblewrap features of the big launchers. The closest
matches:

| Project | Why it was close | Why it didn't fit |
| --- | --- | --- |
| wLib (kirin-3/wLib) | Manager for libraries of downloaded indie games; bubblewrap sandbox; per-game "no internet" | wLib becomes the launcher and runs Proton through umu. Here Steam is the launcher and Steam's own Proton runs *inside* the custom sandbox. Its sandbox rules aren't documented. |
| Heronite | Mature; has a sandbox mode (no network, no home) | A big multi-store launcher; doesn't write Steam shortcuts or menu entries |
| Lobby, CorkyTux, Zaun | bubblewrap per game | Very early projects built around umu; they read Steam shortcuts but don't create them |
| SteamTinkerLaunch, Steam ROM Manager | Add non-Steam shortcuts with Proton and artwork | No sandbox |
| gamebox, run-in-sandbox | bubblewrap + Wine/Proton wrappers | Command line only, no game management |

None of them gives "a Steam shortcut whose launch option wraps Steam's Proton
in my own bubblewrap policy", plus menu entries and artwork, as a GUI over
files other tools also edit. So the project went ahead.

## 3. Choose the language and toolkit

The first plan was Python + PyQt6. Memory use was a concern, but measuring an
existing Python GUI showed far less than expected, so "Rust uses less memory"
wasn't a given. Rust was chosen by preference, with iced as the toolkit
([Decisions](Decisions#rust--iced)).

## 4. Survey real data before writing code

Before any code, an existing Steam setup was inspected. Cases to handle:

- Shortcuts with **empty** launch options or the old `unshare -r -n %command%`,
  so the GUI had to flag sandbox status per launcher.
- Games in a second library, outside the default one.
- One game with **two** Steam shortcuts (`.exe` and `.sh`), which is
  why games are grouped by folder, not by shortcut.
- Steam writing `appname` in lowercase (older files have `AppName`), so
  lookups must ignore case.
- Steam writing `StartDir` **without** quotes and `Exe` **with** them.
- `Exec=` lines in menu entries both with and without quotes.
- `game_saves/ubuntu12_32`: a save folder an earlier version of the sandbox made by
  taking the game name from a Steam runtime path. This is a typical
  "leftover".
- `.exe` shortcuts with **no** Proton mapping, and no global Steam Play
  default either, so Steam would try to run them natively.

## 5. Read the iced 0.14 source, not memory

iced changes its API between minor versions. After `cargo fetch`, the
installed source was read for the signatures actually used: the
`application()` builder, `Task`, `checkbox` (0.14 takes only `is_checked`, and
the label is a method), `pick_list`, `table`, styles, and `ICED_BACKEND`. The
`table` widget turned out to have no row selection, which is why the layout is
a list plus a detail pane.

## 6. Core first, with tests, then front ends

Order of work: `env` → `util` → `naming` → `vdf` → `compat` → `steam` →
`desktop` → `icon` → `library` → `ops` → `saves` → `launch` → `cli` → `gui`.

Every core module has tests, and nothing has a front end before its tests
pass. Two tests read the real machine's files **without writing them**: the
binary VDF round trip, and a set+remove of an unused appid in `config.vdf`.
Both passed on the first run, which was the strongest early sign the formats
were right.

Running `gamma list` against the real library before writing the GUI caught
two judgement errors:

- Orphaned **Proton prefixes** were ticked for deletion
  by default. They can hold a removed game's saves, so now they start unticked
  like save folders.
- "No Proton set" would be a false alarm if Steam had a global default
  (appid `0`). That case is now handled.

## 7. Check the GUI with screenshots, and measure

The GUI was launched against the real library and screenshotted with
`spectacle`. A hidden `--select <name>` flag was added so a specific game can
be shown without clicking. This caught:

- an invisible status bar (secondary text on a secondary background)
- SVG icons from user-installed icon themes not resolving

Then memory, in the same session:

| Renderer | RSS | PSS |
| --- | --- | --- |
| wgpu (iced default) | 224 MB | 144 MB |
| tiny-skia (CPU) | 28 MB | 21 MB |

wgpu's cost is almost all mapped Mesa/Vulkan driver code (`RssFile` 176 MB).
A list-and-buttons app doesn't need a GPU, so wgpu was removed from the build
([Decisions](Decisions#cpu-rendering-tiny-skia)). One wrong reading on the
way: the first tiny-skia measurement looked "too good". It turned out KDE's
focus-stealing prevention had kept the window in the background, so the
screenshot showed a different window. It was re-checked with a full-screen
capture before trusting the number.

## 8. What was left out on purpose

Playtime, notes and tags were left out of the first version. Also not
done at first (see [Roadmap](Roadmap)): an artwork picker inside the GUI
(added later as ArFi), and per-game sandbox switches, since the sandbox
policy lives in `scripts/sandbox-game.sh`.
