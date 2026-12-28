# Sandbox Contract

`scripts/sandbox-game.sh` and GamMa each work out the same facts about a
game on their own: the sandbox at every launch, GamMa at every scan. If the
two disagree, GamMa shows, backs up or deletes folders the sandbox doesn't
use. These are the rules both sides must follow.

## Game root (the writable folder)

```
exe under <library>/<X>/...  ->  <library>/<X>
anything else                ->  the exe's own folder
```

- Sandbox: `GAME_ROOT`.
- GamMa: `naming::game_root`.

The libraries are the `library = <dir>` lines of
`~/.config/gamma/settings.conf` (`$XDG_CONFIG_HOME/gamma/settings.conf` if
that is set to an absolute path). No file means one library,
`/opt/games`; a file with no library lines means none. Both sides:

- trim spaces around the key and value, and skip any line that isn't
  `library = /absolute/path` (GamMa reports skipped lines as a warning,
  except its own `tag`, `steamgriddb_key` and `add_launchers` lines, which
  the script skips)
- resolve symlinks in each library path and ignore `/`
- match the exe's folder against `<library>/*`; when libraries are nested,
  the deepest (longest) match wins

Only libraries get the top-level-folder rule. An exe sitting directly in a
library is refused by `gamma add`: its root would be the whole library.
Changing the library list changes the root (and so the save folder) of games
inside the added or removed library; the Settings dialog lists them first.

## Game name (save and prefix folders)

The name is the last component of the game root.

- Sandbox: `GAME_NAME`.
- GamMa: `Game::save_name`.

It names:

- `~/.local/share/game_saves/<name>`: bound over `~/.renpy`,
  `~/.local/share/<name>` and `~/.config/<name>` inside the sandbox; also
  holds `last-launch.log`
- `~/.local/share/game_prefixes/<name>`: the Wine prefix, for `.exe` games
  launched from the menu (not via Steam)

## Launcher forms GamMa recognises as sandboxed

- **Menu entries:** the first `Exec=` argument resolves to the sandbox script,
  and the second argument is the exe.
- **Steam shortcuts:** `LaunchOptions` contains the script's path, or its file
  name.

`unshare ... -n ...` counts as "network blocked only". Anything else counts
as not sandboxed.

## The script's location

The script lives in the repo at `scripts/sandbox-game.sh`. GamMa embeds it
and installs it as `~/.local/share/gamma/sandbox-game.sh` (`sandbox::install`,
whenever that copy is missing or different), and every launcher it writes
uses that path. `GAMMA_SANDBOX_SCRIPT` points GamMa at a script you maintain
yourself; GamMa then uses that path and never writes it.

Steam shortcuts hold the script's absolute path, so a different path breaks
or bypasses existing launchers: see
[Decisions](Decisions#sandbox-gamesh-stays-a-bash-script-embedded-and-installed-by-gamma)
for moving from an older location.

## Debug

`SANDBOX_DEBUG=1` ("Play with debug log") turns on `set -x` in the script and
Proton's log. Both are written to the save folder, and GamMa's "Last launch
log" button shows `last-launch.log`.
