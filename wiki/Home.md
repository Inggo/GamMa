# GamMa developer docs

How GamMa was built, why it's built this way, and how its parts work. For
what it does and how to run it, see the README in the repo.

## Pages

- [Development Process](Development-Process): how the project was built,
  step by step
- [Decisions](Decisions): every design choice with its reasons and the
  alternatives that were turned down
- [Architecture](Architecture): modules, data flow, and the GUI's update loop
- [Steam Files](Steam-Files): `shortcuts.vdf`, `config.vdf`, appids, artwork,
  and why Steam must be closed
- [Sandbox Contract](Sandbox-Contract): what GamMa and `sandbox-game.sh` must
  agree on
- [Testing](Testing): what is tested, how, and what is checked by hand
- [Roadmap](Roadmap): known limits and ideas for later

## Reading these pages

They're written as a GitHub wiki, so page links have no `.md`
(`[Decisions](Decisions)`). They work on GitHub's wiki, but not when you
browse `wiki/` in the repo view.

To publish them, create the wiki once in the repo settings and add one page
there, so GitHub makes the wiki repo. Then:

```sh
git clone git@github.com:<user>/GamMa.wiki.git /tmp/gamma-wiki
cp wiki/*.md /tmp/gamma-wiki/      # from the GamMa checkout
cd /tmp/gamma-wiki && git add -A && git commit -m "Update docs" && git push
```

`_Sidebar.md` becomes the wiki's sidebar on every page.
