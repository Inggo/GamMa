# Roadmap

## Known limitations

- **Saves inside the game folder** (some Unity games) aren't part of backups.
- **Per-game sandbox options** (allow network for one game, extra folders):
  the policy is all in `scripts/sandbox-game.sh`, which has no per-game config yet.
- **Proton list** shows custom tools plus `proton_experimental`. Valve's
  numbered Protons (`proton_9`, ...) aren't listed, because their internal
  names can't be read reliably from `steamapps/common`. They still show up
  if a game already uses one.
- **Multiple Steam users:** shortcuts of every user are shown and removed, but
  new ones go to the most recently used account. The CLI has
  `--steam-user`; the GUI doesn't.
- **No live refresh:** changes made outside GamMa show after Rescan. The
  "Steam: running" label updates on each scan and before each change.

## Ideas, roughly by value

1. ~~An artwork picker in the GUI.~~ Done: ArFi, embedded as an iced
   component ([Decisions](Decisions#artwork-picker-arfi-embedded-as-an-iced-component)).
2. Per-game sandbox settings: a small config file per game that
   `sandbox-game.sh` reads (network on/off, extra read-only folders), edited
   in GamMa.
3. A "Move game" action: move the folder and rewrite every launcher, which
   changes the appid. Artwork and compatdata would need renaming to match.
4. Import a downloaded archive: extract it into a game library, then go straight to
   Add.
5. Playtime, notes and tags (left out of version 1 on purpose).
6. Watch the files GamMa reads (inotify) for live refresh.
