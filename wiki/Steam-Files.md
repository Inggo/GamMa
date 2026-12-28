# Steam Files

What GamMa reads and writes in a Steam install, as observed with a
late-2026 client. Steam doesn't document any of it.

## Locations

The Steam root is the first of these that has `config/config.vdf`:

- `~/.steam/debian-installation`: the Ubuntu `steam` package
  (`~/.steam/root` links here).
- `~/.local/share/Steam`
- `~/.var/app/com.valvesoftware.Steam/.local/share/Steam` (Flatpak)

The user is `userdata/<accountid>`, skipping `0`. When there are several, the
one whose `config/localconfig.vdf` changed last is used (the last login).

## `userdata/<id>/config/shortcuts.vdf`: non-Steam shortcuts

Binary KeyValues: a sequence of records ending in `0x08`. Each record is a
type byte, the key as a NUL-terminated string, then the value:

| Type | Value |
| --- | --- |
| `0x00` | nested map |
| `0x01` | NUL-terminated UTF-8 string |
| `0x02` | int32, little-endian |
| `0x03` | float32 |
| `0x04` | pointer (int32) |
| `0x06` | color (int32) |
| `0x07` | uint64 |

`0x05` (wide string) never appears here and is rejected.

The layout is `shortcuts` → `"0"`, `"1"`, ... → one map per shortcut. The
indices must be consecutive, so GamMa renumbers them on save. Fields, in the
order and spelling this client writes them:

```
appid (int, signed)   appname   Exe ("quoted")   StartDir (unquoted, trailing /)
icon   ShortcutPath   LaunchOptions   IsHidden   AllowDesktopConfig
AllowOverlay   OpenVR   Devkit   DevkitGameID   DevkitOverrideAppID
LastPlayTime   FlatpakAppID   sortas   tags (map)
```

- Key case varies between client versions (`AppName` / `appname`), so every
  lookup ignores case.
- `Exe` is quoted; `StartDir` is not, in the files this was checked against.

### appid

```
appid = crc32(quoted_exe + name) | 0x80000000
```

It's stored as a signed int32. The top bit marks a shortcut; store appids
never have it. GamMa relies on that to recognise leftovers safely. If the
computed id is already taken, GamMa increments it (keeping the top bit).

Renaming a shortcut doesn't change its stored appid, so artwork and the Proton
setting survive a rename.

### Launching

`steam steam://rungameid/<(appid << 32) | 0x02000000>`

### Launch options

`LaunchOptions` is `'<sandbox-game.sh>' %command%`, quoted only when the path
needs it. With Proton, Steam expands `%command%` to its whole chain:

```
steam-launch-wrapper -- reaper SteamLaunch AppId=N -- <runtime>/_v2-entry-point
  --verb=waitforexitandrun -- <proton>/proton waitforexitandrun <game.exe>
```

`sandbox-game.sh` splits that chain. Steam's wrapper and reaper stay outside
the sandbox; the runtime, Proton and the game run inside.

## `config/config.vdf`: `CompatToolMapping`

Text KeyValues, indented with tabs, in which Proton each appid uses:

```
				"CompatToolMapping"
				{
					"3162540917"
					{
						"name"		"GE-Proton10-34"
						"config"		""
						"priority"		"250"
					}
```

- Appid `"0"`, if present, is the global "Steam Play for all titles" default.
- GamMa puts new entries first in the block, as Steam does. Everything
  outside the entry being edited is left byte for byte.
- An `.exe` shortcut with no entry, and no global default, gets no Proton at
  all, so Steam tries to run the `.exe` natively. `gamma list` warns about
  this.

Tool names: a custom tool's internal name is the first key under
`"compat_tools"` in `compatibilitytools.d/<dir>/compatibilitytool.vdf`. GamMa
lists custom tools newest first (by folder mtime), then
`proton_experimental`.

## Per-appid folders

| Path | What |
| --- | --- |
| `steamapps/compatdata/<appid>` | Proton prefix. Saves live under `pfx/drive_c/users/steamuser`. |
| `steamapps/shadercache/<appid>` | Shader cache |
| `userdata/<id>/config/grid/<appid>{,p,_hero,_logo,_icon}.{png,jpg}` | Library artwork: wide capsule, portrait, hero, logo, icon |

Art matching requires the character after the appid to be a non-digit, so
`123_hero.png` belongs to 123 and `1234.png` doesn't.

## Why Steam must be closed

The running client keeps `shortcuts.vdf` and `config.vdf` in memory and
writes them out on exit, which silently undoes outside edits. GamMa closes it
with `steam -shutdown`, waits up to 90 s for the `steam` process to go away
(plus 2 s for its last writes), edits, and starts it again in its own
process group.
