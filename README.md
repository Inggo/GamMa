# GamMa

**Gam**e **Ma**nager: a GUI (and CLI) for running non-Steam games sandboxed on
Linux.

Every game runs through [`scripts/sandbox-game.sh`](scripts/sandbox-game.sh)
(bubblewrap: no network, empty `$HOME`, read-only `/`, only the game's own
folder writable). GamMa embeds that script, installs it as
`~/.local/share/gamma/sandbox-game.sh`, sets up the launchers that use it and
keeps track of everything that belongs to a game.

## What it does

- **Library**: every game found on disk, from app-menu entries, Steam
  non-Steam shortcuts and the folders in your game libraries (default
  `/opt/games`, set in Settings), grouped by game folder.
  It warns about launchers that aren't sandboxed (or only block the network
  with `unshare -r -n`), `.exe` shortcuts with no Proton, and missing files.
  The list shows at once; file checks and folder sizes fill in behind it.
  Games on a network drive (NFS, SMB, sshfs, ...) are marked as such and
  only checked when you open them, so a busy NAS doesn't hold up the rest.
- **Add**: icon (extracted from the game), app-menu entry, Steam shortcut with
  the sandbox as its launch option, the Proton version, and then the artwork
  picker for the new game. For an `.exe`, the app-menu entry runs it through
  Wine (prefix in `~/.local/share/game_prefixes/<game>`, made on first
  launch) and the Steam shortcut through Proton; untick either one, e.g.
  for a Steam-only game. Which start ticked is a setting.
- **Artwork**: **Find artwork** next to a Steam shortcut opens the artwork
  picker ([ArFi](https://github.com/Inggo/GamMa-ArFi), the `gamma-arfi`
  crate) inside the window. It searches the Steam store, SteamGridDB,
  F95Zone, VNDB, itch.io and the game's own folder, shows ranked thumbnails per slot (portrait, wide capsule, hero, logo) with
  crop previews, and lists every file it will write, replace or delete
  before **Apply** writes them to Steam's grid folder. Steam can stay open;
  it shows the new art after a restart or a switch of library view.
  Downloads are cached in `~/.cache/arfi`.
- **Play**: sandboxed directly, with an optional debug log, or through Steam.
- **Manage**:
  - rename the game
  - change or re-extract the icon
  - switch Proton version
  - "Sandbox everything" moves launchers that aren't sandboxed onto `sandbox-game.sh`
  - open the game, save and prefix folders
  - read the last launch log
- **Saves**: back up, restore and wipe saves. Backups go to
  `~/.local/share/gamma/backups/<game>/`.
- **Remove**: a checklist of everything that belongs to the game (menu entry,
  icon, Steam shortcut, artwork, Proton prefix and setting, shader cache,
  saves, the folder). Saves and prefixes start unticked, since Proton
  prefixes hold the saves of games played through Steam. **Steam only**,
  **Wine only** and **All** tick one side's items and untick the rest: Steam
  only takes the shortcut, its artwork, Proton prefix and setting and shader
  cache; Wine only takes the menu entry and Wine prefix (and the icon when no
  Steam shortcut is left to use it). The saves folder and the game folder are
  shared by both, so only All ticks them.
- **Leftovers**: saves, prefixes, icons, artwork and Proton settings that no
  game uses any more. Leftover Steam appids are labelled with what they last
  launched, from Steam's `logs/gameprocess_log*.txt` (or "origin unknown":
  Steam only keeps the current log and one older copy).
- **Settings**: the list of game libraries. Every folder directly inside a
  library is a game. A game anywhere inside one uses that top-level folder
  as its game folder (writable in the sandbox) and its save-folder name;
  games elsewhere use the exe's own folder. The dialog lists the games whose
  save folder would change before you save. Also the tag (default `games`):
  menu entries for library games are named `<slug>.<tag>.desktop` and their
  icons go in `~/.local/share/icons/<tag>`; changing it doesn't rename
  existing entries. What Add starts with ticked: app menu and Steam
  (default), Steam only, or app menu only ("Add to Steam" / "Add to app
  menu" on a game that has one of them always tick the missing one). And
  the SteamGridDB API key
  (steamgriddb.com, Preferences, API); without it the picker skips
  SteamGridDB. GamMa doesn't read `$STEAMGRIDDB_API_KEY`: the key in
  Settings is the only one it uses.

Steam overwrites its config files when it exits, so GamMa only edits them
while Steam is closed. If Steam is running, GamMa offers to close it, make the
change, and start it again. To make several Steam changes without a restart
each time, use **Close Steam** in the header first and **Start Steam** when
you're done (with Steam closed, changes don't touch it). Every Steam file is backed up (`*.bak-<timestamp>`)
before it's edited.

## Build and run

```sh
cargo build --release
./target/release/gamma              # GUI
./target/release/gamma --help       # CLI
cargo test                          # tests (never touch the real Steam files)
scripts/install-desktop.sh          # build, then add GamMa to the app menu
```

`scripts/install-desktop.sh` writes `~/.local/share/applications/gamma.desktop`
from [`data/gamma.desktop`](data/gamma.desktop) (`--uninstall` removes it).
The entry runs `target/release/gamma` from the checkout, so after pulling
changes a `cargo build --release` is enough to update it. The window's
Wayland app id is `gamma` (`StartupWMClass=gamma`), so the desktop matches
the window to that entry.

The sandbox script needs no install step. GamMa writes its embedded copy of
`scripts/sandbox-game.sh` to `~/.local/share/gamma/sandbox-game.sh` when the
GUI starts, before it adds or sandboxes a game, and before a direct launch,
whenever the file there is missing or different. Edit the script in the repo
and rebuild; changes to the installed copy are overwritten. To use a script
of your own instead, set `GAMMA_SANDBOX_SCRIPT` to its path (GamMa then never
writes it).

Needs Rust 1.88+ (edition 2024). Programs it runs: `bwrap`, `wrestool` and
`icotool` (icoutils), `magick` (ImageMagick), `tar`, `xdg-open` and `steam`.
The artwork picker needs network access (a firewall such as OpenSnitch will
ask about the `gamma` binary). It comes from the `gamma-arfi` git dependency;
to build against a local ArFi checkout next to this one, copy
`.cargo/config.example.toml` to `.cargo/config.toml`.

## CLI

```sh
gamma add /opt/games/Game/Game.exe [--name "Name"] [--proton GE-Proton10-34] [--no-steam] [--no-menu] [--restart-steam]
gamma remove /opt/games/Game        # dry run
gamma remove /opt/games/Game --yes [--purge-saves] [--keep-folder] [--restart-steam]
gamma list [--network]                  # games and their problems (--network: also check games on network drives)
gamma leftovers [--yes]                 # unused saves/prefixes/art; dry run without --yes
```

`gamma add` makes both launchers unless given `--no-menu` or `--no-steam`;
it ignores the Add setting, so scripts behave the same everywhere.
It doesn't pick artwork: use the GUI's **Find artwork** button, or
`arfi find --shortcut "Name"` from ArFi.

## Files it touches

| What | Where |
| --- | --- |
| Menu entries | `~/.local/share/applications/<slug>[.<tag>].desktop` (tag from Settings, default `games`) |
| Icons | `~/.local/share/icons/<tag>/<slug>.png` |
| Steam shortcuts | `<steam>/userdata/<id>/config/shortcuts.vdf` |
| Proton per shortcut | `<steam>/config/config.vdf` (`CompatToolMapping`) |
| Artwork | `<steam>/userdata/<id>/config/grid/<appid>*` |
| Sandbox saves / Wine prefixes | `~/.local/share/game_saves/<game>`, `~/.local/share/game_prefixes/<game>` |
| Save backups | `~/.local/share/gamma/backups/<game>/` |
| Sandbox script | `~/.local/share/gamma/sandbox-game.sh` (installed from `scripts/sandbox-game.sh`) |
| Settings | `~/.config/gamma/settings.conf` (`$XDG_CONFIG_HOME` if set), mode 0600 since it holds the SteamGridDB key; `sandbox-game.sh` reads its `library` lines too |
| Artwork downloads | `~/.cache/arfi` (shared with the `arfi` binary) |

`GAMMA_SANDBOX_SCRIPT` overrides the path of `sandbox-game.sh` (and stops
GamMa from installing it).

## Developer docs

`wiki/` holds the development notes: the decisions, the architecture, and how
Steam's files work. It's written as a GitHub wiki; see `wiki/Home.md` for how
to publish it.

## License

[MIT](LICENSE)
