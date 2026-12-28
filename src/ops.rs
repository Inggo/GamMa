//! Everything that changes the machine: add, remove, clean up, manage.
//!
//! Destructive work is described first as a [`Plan`] (a checklist of
//! [`Item`]s) and only carried out by [`Plan::apply`]. The CLI prints a plan
//! as its dry run; the GUI shows it as checkboxes. Both apply the same thing.
//!
//! Functions that write `shortcuts.vdf` or `config.vdf` refuse to run while
//! Steam is open ([`ensure_steam_closed`]); closing and restarting Steam is
//! the front end's job, because only it can ask the user.

use anyhow::{Context, Result, bail};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use crate::desktop;
use crate::env::Env;
use crate::icon;
use crate::library::{Game, Launcher, LauncherKind, Library};
use crate::naming;
use crate::sandbox;
use crate::steam::{self, Sandbox, ShortcutsFile, Steam};
use crate::util;

pub fn ensure_steam_closed(env: &Env) -> Result<()> {
    if env.guard_steam && steam::is_running() {
        bail!("Steam is running: close it first (it would overwrite its config files on exit)");
    }
    Ok(())
}

fn find_steam(env: &Env) -> Result<Steam> {
    Steam::find(env).context("Steam install not found")
}

// ---------------------------------------------------------------- plans --

#[derive(Debug, Clone, PartialEq)]
pub enum Step {
    Delete(PathBuf),
    RemoveShortcut { vdf: PathBuf, appid: u32 },
    RemoveCompat { appid: u32 },
}

#[derive(Debug, Clone)]
pub struct Item {
    pub category: &'static str,
    pub label: String,
    /// A second, dimmer line: e.g. what a leftover Steam appid belonged to.
    pub detail: Option<String>,
    pub size: u64,
    pub step: Step,
    pub selected: bool,
}

/// Which launcher's traces a removal targets: see [`Plan::select_side`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    /// Steam shortcut, its artwork, Proton prefix and setting, shader cache.
    Steam,
    /// Menu entry (the sandboxed launcher) and its Wine prefix.
    Wine,
    /// Everything in the plan.
    All,
}

#[derive(Debug, Clone, Default)]
pub struct Plan {
    pub items: Vec<Item>,
}

impl Plan {
    fn push(&mut self, category: &'static str, label: String, size: u64, step: Step, selected: bool) {
        if !self.items.iter().any(|i| i.step == step) {
            self.items.push(Item { category, label, detail: None, size, step, selected });
        }
    }

    fn delete(&mut self, category: &'static str, path: &Path, selected: bool) {
        if fs::symlink_metadata(path).is_ok() {
            self.push(category, path.display().to_string(), util::dir_size(path), Step::Delete(path.to_path_buf()), selected);
        }
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn selected(&self) -> impl Iterator<Item = &Item> {
        self.items.iter().filter(|i| i.selected)
    }

    /// Tick the items of one side of a removal plan and untick the rest.
    /// Items both sides use (icon, saves, game folder) are only ticked by
    /// [`Side::All`], so removing one side never breaks the other; the icon is
    /// also ticked by [`Side::Wine`] when the plan has no Steam shortcut.
    pub fn select_side(&mut self, side: Side) {
        let has_shortcut = self.items.iter().any(|i| matches!(i.step, Step::RemoveShortcut { .. }));
        for i in &mut self.items {
            i.selected = match (side, i.category) {
                (Side::All, _) => true,
                (Side::Steam, "Steam shortcut" | "Steam artwork" | "Proton prefix" | "Shader cache" | "Proton setting") => true,
                (Side::Wine, "Menu entry" | "Wine prefix") => true,
                (Side::Wine, "Icon") => !has_shortcut,
                _ => false,
            };
        }
    }

    pub fn needs_steam_closed(&self) -> bool {
        self.selected().any(|i| !matches!(i.step, Step::Delete(_)))
    }

    /// Carry out the selected items: Steam files first (one backup and one
    /// write per file), then deletions, the game folder last. Keeps going
    /// after a failed item and reports every failure at the end.
    pub fn apply(&self, env: &Env) -> Result<Vec<String>> {
        if self.needs_steam_closed() {
            ensure_steam_closed(env)?;
        }
        let mut log = Vec::new();
        let mut errors = Vec::new();

        let mut by_vdf: BTreeMap<&Path, Vec<u32>> = BTreeMap::new();
        let mut compat = Vec::new();
        let mut deletes = Vec::new();
        for i in self.selected() {
            match &i.step {
                Step::RemoveShortcut { vdf, appid } => by_vdf.entry(vdf).or_default().push(*appid),
                Step::RemoveCompat { appid } => compat.push(*appid),
                Step::Delete(p) => deletes.push(p),
            }
        }
        for (vdf, ids) in by_vdf {
            let r = ShortcutsFile::load(vdf).and_then(|mut f| {
                let n = f.remove(&ids);
                let b = f.save()?;
                Ok((n, b))
            });
            match r {
                Ok((n, b)) => log.push(format!(
                    "removed {n} Steam shortcut(s) from {} (backup {})",
                    vdf.display(),
                    b.map(|b| b.display().to_string()).unwrap_or_default()
                )),
                Err(e) => errors.push(format!("{}: {e:#}", vdf.display())),
            }
        }
        if !compat.is_empty() {
            match find_steam(env) {
                Ok(s) => {
                    for id in compat {
                        match s.remove_compat_tool(id) {
                            Ok(true) => log.push(format!("removed Proton setting for {id}")),
                            Ok(false) => {}
                            Err(e) => errors.push(format!("Proton setting {id}: {e:#}")),
                        }
                    }
                }
                Err(e) => errors.push(format!("{e:#}")),
            }
        }
        // longest paths first, so the game folder itself goes last
        deletes.sort_by_key(|p| std::cmp::Reverse(p.components().count()));
        let mut desktop_changed = false;
        for p in deletes {
            match util::remove_path(p, env) {
                Ok(()) => {
                    desktop_changed |= p.extension().is_some_and(|e| e == "desktop");
                    log.push(format!("deleted {}", p.display()));
                }
                Err(e) => errors.push(format!("{e:#}")),
            }
        }
        if desktop_changed {
            desktop::refresh_db(&env.apps_dir);
        }
        if !errors.is_empty() {
            bail!("{}\n\nDone before the errors:\n{}", errors.join("\n"), log.join("\n"));
        }
        Ok(log)
    }
}

/// Everything that belongs to the game folder `root`. Saves and prefixes
/// (Wine and Proton) are listed but only selected with `purge_saves`; the folder itself only with
/// `delete_folder`.
pub fn remove_plan(env: &Env, root: &Path, purge_saves: bool, delete_folder: bool) -> Result<Plan> {
    let root = util::resolve(root);
    if env.library_roots().contains(&root) || root.components().count() < 3 {
        bail!("refusing to remove {}", root.display());
    }
    let mut plan = Plan::default();

    // menu entries (any that point into the folder) and their icons
    for d in desktop::read_all(&env.apps_dir) {
        if d.is_steam_store_entry() || !d.points_into(&root) {
            continue;
        }
        plan.delete("Menu entry", &d.path, true);
        if let Some(i) = icon::resolve(env, &d.icon)
            && util::is_inside(&i, &util::resolve(&env.icons_dir)) {
                plan.delete("Icon", &i, true);
            }
    }

    // Steam shortcuts whose Exe or StartDir is inside, with their art and Proton data
    let steam = Steam::find(env);
    for vdf in steam::all_shortcut_files(env) {
        let f = ShortcutsFile::load(&vdf)?;
        let user = vdf.parent().and_then(Path::parent).unwrap_or(Path::new("/")).to_path_buf();
        for s in f.entries() {
            let hit = util::is_inside(&s.exe, &root) || (!s.start_dir.is_empty() && util::is_inside(Path::new(&s.start_dir), &root));
            if !hit {
                continue;
            }
            plan.push(
                "Steam shortcut",
                format!("{} (appid {})", s.name, s.appid),
                0,
                Step::RemoveShortcut { vdf: vdf.clone(), appid: s.appid },
                true,
            );
            for art in steam::grid_art(&user, s.appid) {
                plan.delete("Steam artwork", &art, true);
            }
            if let Some(st) = &steam {
                // holds the saves of games played through Steam: kept like saves
                plan.delete("Proton prefix", &st.compatdata(s.appid), purge_saves);
                plan.delete("Shader cache", &st.shadercache(s.appid), true);
                if st.compat_mapping().contains_key(&s.appid.to_string()) {
                    plan.push("Proton setting", format!("Proton setting for {}", s.appid), 0, Step::RemoveCompat { appid: s.appid }, true);
                }
            }
        }
    }

    let save_name = root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    plan.delete("Saves", &env.saves_dir.join(&save_name), purge_saves);
    plan.delete("Wine prefix", &env.prefixes_dir.join(&save_name), purge_saves);
    plan.delete("Game folder", &root, delete_folder);
    Ok(plan)
}

/// The library's leftovers as a plan. Save folders and prefixes (Wine and
/// Proton) with anything in them start unticked: a "leftover" save may be a
/// game that was only moved, or one you want to come back to.
pub fn leftovers_plan(lib: &Library) -> Plan {
    let mut plan = Plan::default();
    for l in &lib.leftovers {
        // Proton prefixes hold the saves of games that ran through Steam
        let precious = l.what == "Save folder" || l.what == "Wine prefix" || l.what.starts_with("Proton prefix");
        let selected = !precious || l.size == 0;
        match l.compat_appid {
            Some(id) => plan.push("Proton setting", l.what.clone(), 0, Step::RemoveCompat { appid: id }, true),
            None => plan.push("Leftover", format!("{}: {}", l.what, l.path.display()), l.size, Step::Delete(l.path.clone()), selected),
        }
        if let Some(item) = plan.items.last_mut() {
            item.detail = l.origin.clone();
        }
    }
    plan
}

// ------------------------------------------------------------------ add --

#[derive(Debug, Clone)]
pub struct AddOptions {
    pub exe: PathBuf,
    pub name: String,
    pub slug: String,
    pub menu: bool,
    pub steam: bool,
    /// Proton for .exe games; `None` = Steam's newest custom tool.
    pub proton: Option<String>,
    /// Overwrite an existing menu entry / icon.
    pub force: bool,
    pub steam_user: Option<String>,
}

impl AddOptions {
    /// Sensible defaults for this exe.
    pub fn for_exe(env: &Env, exe: &Path) -> AddOptions {
        let exe = util::resolve(exe);
        let root = naming::game_root(&exe, &env.library_roots());
        let name = naming::display_name_from(&root.file_name().unwrap_or_default().to_string_lossy());
        AddOptions { slug: naming::slugify(&name), name, exe, menu: true, steam: true, proton: None, force: false, steam_user: None }
    }
}

#[derive(Debug, Clone, Default)]
pub struct AddReport {
    pub log: Vec<String>,
    pub appid: Option<u32>,
    pub user: Option<PathBuf>,
}

/// A native Linux launcher next to an .exe usually runs better than Proton.
pub fn native_alternative(exe: &Path) -> Option<PathBuf> {
    if !exe.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe")) {
        return None;
    }
    [exe.with_extension("sh"), exe.with_extension("")].into_iter().find(|p| p != exe && util::is_executable(p))
}

/// Checks that don't change anything: is this something we can set up?
pub fn validate_exe(env: &Env, exe: &Path) -> Result<PathBuf> {
    let exe = util::resolve(exe);
    if !exe.is_file() {
        bail!("not a file: {}", exe.display());
    }
    let libraries = env.library_roots();
    let root = naming::game_root(&exe, &libraries);
    if root == Path::new("/") || root == env.home || libraries.contains(&root) || root.components().count() < 3 {
        bail!("refusing: the game folder would be {}", root.display());
    }
    let is_exe = exe.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe"));
    if !is_exe && !util::is_executable(&exe) {
        bail!("{} isn't executable (chmod +x it first)", exe.display());
    }
    Ok(exe)
}

/// Icon, menu entry, Steam shortcut + Proton. Running it again on a game
/// that's already set up updates its Steam shortcut in place.
pub fn add(env: &Env, o: &AddOptions) -> Result<AddReport> {
    let exe = validate_exe(env, &o.exe)?;
    let libraries = env.library_roots();
    let root = naming::game_root(&exe, &libraries);
    let is_exe = exe.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe"));
    let name = o.name.trim();
    if name.is_empty() {
        bail!("the game needs a name");
    }
    let slug = if o.slug.trim().is_empty() { naming::slugify(name) } else { naming::slugify(&o.slug) };
    if slug.is_empty() {
        bail!("can't make a file name out of {name:?}; set a slug");
    }
    if o.steam {
        ensure_steam_closed(env)?;
    }
    let mut r = AddReport::default();
    if let Some(p) = sandbox::install(env)? {
        r.log.push(format!("[sandbox] installed {}", p.display()));
    }

    // 1. icon
    let mut icon_path = Some(env.game_icons_dir.join(format!("{slug}.png")));
    let dest = icon_path.clone().unwrap();
    if dest.exists() && !o.force {
        r.log.push(format!("[icon]  keeping {}", dest.display()));
    } else {
        match icon::extract(&exe, &root, &dest) {
            Ok(true) => r.log.push(format!("[icon]  {}", dest.display())),
            Ok(false) => {
                icon_path = None;
                r.log.push("[icon]  none found (generic icon)".into());
            }
            Err(e) => {
                icon_path = None;
                r.log.push(format!("[icon]  failed: {e:#}"));
            }
        }
    }

    // 2. menu
    if o.menu {
        let file = env.apps_dir.join(naming::desktop_file_name(&slug, &exe, &libraries, &env.tag));
        let existing: Vec<PathBuf> = desktop::read_all(&env.apps_dir)
            .into_iter()
            .filter(|d| d.path != file && !d.is_steam_store_entry() && d.points_into(&root))
            .map(|d| d.path)
            .collect();
        if file.exists() && !o.force {
            r.log.push(format!("[menu]  {} already exists (force to overwrite)", file.display()));
        } else if let (Some(other), false) = (existing.first(), o.force) {
            r.log.push(format!("[menu]  already in the menu via {} (force to add anyway)", other.display()));
        } else {
            desktop::write_game_entry(&file, name, &env.sandbox_script, &exe, icon_path.as_deref())?;
            r.log.push(format!("[menu]  {}", file.display()));
        }
    }

    // 3. Steam
    if o.steam {
        let st = find_steam(env)?;
        let user = st.user(o.steam_user.as_deref())?;
        let vdf = steam::shortcuts_path(&user);
        let launch = sandbox_launch_options(env);
        let mut f = ShortcutsFile::load(&vdf)?;
        let (appid, added) = f.upsert(name, &exe, icon_path.as_deref(), &launch);
        let backup = f.save()?;
        if let Some(b) = backup {
            r.log.push(format!("[steam] backup {}", b.display()));
        }
        r.log.push(format!("[steam] {} shortcut '{name}' (appid {appid}): {launch}", if added { "added" } else { "updated" }));
        if is_exe {
            let tool = o.proton.clone().unwrap_or_else(|| st.default_tool());
            let b = st.set_compat_tool(appid, &tool)?;
            r.log.push(format!("[steam] backup {}", b.display()));
            r.log.push(format!("[steam] Proton: {tool} (prefix {})", st.compatdata(appid).display()));
        } else {
            r.log.push("[steam] native game: no Proton".into());
        }
        r.appid = Some(appid);
        r.user = Some(user);
    }
    Ok(r)
}

/// `'/home/u/.local/share/gamma/sandbox-game.sh' %command%`, quoted for Steam's shell.
pub fn sandbox_launch_options(env: &Env) -> String {
    let s = env.sandbox_script.to_string_lossy();
    let quoted = if s.chars().all(|c| c.is_ascii_alphanumeric() || "/._-+".contains(c)) {
        s.into_owned()
    } else {
        format!("'{}'", s.replace('\'', "'\\''"))
    };
    format!("{quoted} %command%")
}

// --------------------------------------------------------------- manage --

fn menu_files(game: &Game) -> Vec<&Path> {
    game.launchers
        .iter()
        .filter_map(|l| match &l.kind {
            LauncherKind::Menu { file } => Some(file.as_path()),
            _ => None,
        })
        .collect()
}

fn shortcuts_by_vdf(game: &Game) -> BTreeMap<PathBuf, Vec<&Launcher>> {
    let mut m: BTreeMap<PathBuf, Vec<&Launcher>> = BTreeMap::new();
    for l in &game.launchers {
        if let LauncherKind::Steam { vdf, .. } = &l.kind {
            m.entry(vdf.clone()).or_default().push(l);
        }
    }
    m
}

/// Rename everywhere the name is shown: menu entries and Steam shortcuts.
/// (The Steam appid stays the same, so artwork and Proton settings keep working.)
pub fn rename(env: &Env, game: &Game, new_name: &str) -> Result<Vec<String>> {
    let new_name = new_name.trim();
    if new_name.is_empty() {
        bail!("the name can't be empty");
    }
    if game.has_steam() {
        ensure_steam_closed(env)?;
    }
    let mut log = Vec::new();
    for f in menu_files(game) {
        desktop::set_key(f, "Name", new_name)?;
        log.push(format!("renamed {}", f.display()));
    }
    for (vdf, ls) in shortcuts_by_vdf(game) {
        let mut f = ShortcutsFile::load(&vdf)?;
        for l in ls {
            f.set_field(l.appid().unwrap(), "AppName", new_name);
        }
        f.save()?;
        log.push(format!("renamed shortcut(s) in {}", vdf.display()));
    }
    Ok(log)
}

pub fn set_proton(env: &Env, appid: u32, tool: &str) -> Result<Vec<String>> {
    ensure_steam_closed(env)?;
    let st = find_steam(env)?;
    let b = st.set_compat_tool(appid, tool)?;
    Ok(vec![format!("Proton for {appid}: {tool} (backup {})", b.display())])
}

/// Use `src` (any image) as the game's icon, or re-extract it from the game
/// files if `src` is `None`. Points every launcher at the new file.
pub fn set_icon(env: &Env, game: &Game, src: Option<&Path>) -> Result<Vec<String>> {
    if game.has_steam() {
        ensure_steam_closed(env)?;
    }
    let dest = env.game_icons_dir.join(format!("{}.png", game.slug()));
    match src {
        Some(src) => icon::convert(src, &dest)?,
        None => {
            let exe = game.find_exe().context("no existing executable to take the icon from")?;
            if !icon::extract(exe, &game.root, &dest)? {
                bail!("no icon found in the game files");
            }
        }
    }
    let mut log = vec![format!("icon: {}", dest.display())];
    for f in menu_files(game) {
        desktop::set_key(f, "Icon", &dest.to_string_lossy())?;
        log.push(format!("updated {}", f.display()));
    }
    for (vdf, ls) in shortcuts_by_vdf(game) {
        let mut f = ShortcutsFile::load(&vdf)?;
        for l in ls {
            f.set_field(l.appid().unwrap(), "icon", dest.to_string_lossy().into_owned());
        }
        f.save()?;
        log.push(format!("updated shortcut icon(s) in {}", vdf.display()));
    }
    Ok(log)
}

/// Whether [`sandbox_all`] will write Steam's files for this game.
pub fn sandbox_all_needs_steam(game: &Game) -> bool {
    game.launchers.iter().any(|l| l.appid().is_some() && l.sandbox != Sandbox::Full)
        || !game.missing_proton().is_empty()
}

/// Move every launcher that isn't fully sandboxed onto `sandbox-game.sh`
/// (old `unshare -r -n` shortcuts, empty launch options, plain menu entries),
/// and give .exe shortcuts without a Proton setting the default one.
pub fn sandbox_all(env: &Env, game: &Game) -> Result<Vec<String>> {
    if sandbox_all_needs_steam(game) {
        ensure_steam_closed(env)?;
    }
    let mut log = Vec::new();
    if let Some(p) = sandbox::install(env)? {
        log.push(format!("installed {}", p.display()));
    }
    for l in game.launchers.iter().filter(|l| l.sandbox != Sandbox::Full) {
        if let LauncherKind::Menu { file } = &l.kind {
            if !l.exe.is_file() {
                log.push(format!("skipped {}: can't tell which file it runs", file.display()));
                continue;
            }
            desktop::set_key(file, "Exec", &desktop::sandbox_exec(&env.sandbox_script, &l.exe))?;
            log.push(format!("sandboxed {}", file.display()));
        }
    }
    let launch = sandbox_launch_options(env);
    for (vdf, ls) in shortcuts_by_vdf(game) {
        let todo: Vec<_> = ls.iter().filter(|l| l.sandbox != Sandbox::Full).collect();
        if todo.is_empty() {
            continue;
        }
        let mut f = ShortcutsFile::load(&vdf)?;
        for l in todo {
            let id = l.appid().unwrap();
            f.set_field(id, "LaunchOptions", launch.as_str());
            f.set_field(id, "AllowOverlay", 0);
            log.push(format!("sandboxed Steam shortcut {} ({id})", l.name));
        }
        f.save()?;
    }
    let missing = game.missing_proton();
    if !missing.is_empty() {
        let st = find_steam(env)?;
        let tool = st.default_tool();
        for id in missing {
            st.set_compat_tool(id, &tool)?;
            log.push(format!("Proton for {id}: {tool}"));
        }
    }
    Ok(log)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library;

    fn setup() -> (tempfile::TempDir, Env) {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        let mut env = Env::new(&base.join("home"), &base.join("games"));
        env.guard_steam = false;
        fs::create_dir_all(env.sandbox_script.parent().unwrap()).unwrap();
        fs::write(&env.sandbox_script, "").unwrap();
        let game = env.libraries[0].join("My Game");
        fs::create_dir_all(&game).unwrap();
        fs::write(game.join("Game.exe"), "MZ").unwrap();
        fs::create_dir_all(env.steam_roots[0].join("config")).unwrap();
        fs::write(env.steam_roots[0].join("config/config.vdf"), "\"x\"\n{\n\t\"CompatToolMapping\"\n\t{\n\t}\n}\n").unwrap();
        fs::create_dir_all(env.steam_roots[0].join("userdata/42/config")).unwrap();
        (tmp, env)
    }

    /// The whole lifecycle, against a fake Steam install.
    #[test]
    fn add_scan_rename_remove() {
        let (_t, env) = setup();
        let exe = env.libraries[0].join("My Game/Game.exe");
        let mut o = AddOptions::for_exe(&env, &exe);
        o.proton = Some("GE-Test".into());
        assert_eq!(o.name, "My Game");
        let r = add(&env, &o).unwrap();
        let appid = r.appid.unwrap();

        let lib = library::scan(&env);
        let g = lib.game(&env.libraries[0].join("My Game")).unwrap();
        assert_eq!(g.launchers.len(), 2, "{:?}", g.launchers);
        assert_eq!(g.sandbox(), Sandbox::Full);
        assert_eq!(g.steam[0].tool.as_deref(), Some("GE-Test"));

        rename(&env, g, "Renamed").unwrap();
        let lib = library::scan(&env);
        let g = lib.game(&env.libraries[0].join("My Game")).unwrap();
        assert_eq!(g.name, "Renamed");
        assert!(g.launchers.iter().all(|l| l.name == "Renamed"));

        // re-adding updates instead of duplicating
        add(&env, &o).unwrap();
        assert_eq!(library::scan(&env).game(&g.root).unwrap().launchers.len(), 2);

        fs::create_dir_all(env.saves_dir.join("My Game")).unwrap();
        let plan = remove_plan(&env, &g.root, false, true).unwrap();
        let cats: Vec<&str> = plan.items.iter().map(|i| i.category).collect();
        assert!(cats.contains(&"Menu entry") && cats.contains(&"Steam shortcut") && cats.contains(&"Proton setting"));
        assert!(!plan.items.iter().find(|i| i.category == "Saves").unwrap().selected);
        plan.apply(&env).unwrap();

        assert!(!g.root.exists());
        assert!(env.saves_dir.join("My Game").exists(), "saves kept");
        let lib = library::scan(&env);
        assert!(lib.games.is_empty());
        assert!(!Steam::find(&env).unwrap().compat_mapping().contains_key(&appid.to_string()));
        assert!(lib.leftovers.iter().any(|l| l.what == "Save folder"));
    }

    #[test]
    fn select_side() {
        let cats = [
            "Menu entry", "Icon", "Steam shortcut", "Steam artwork", "Proton prefix", "Shader cache", "Proton setting", "Saves",
            "Wine prefix", "Game folder",
        ];
        let mut plan = Plan::default();
        for (n, c) in cats.iter().enumerate() {
            let step = if *c == "Steam shortcut" { Step::RemoveShortcut { vdf: "/x".into(), appid: 1 } } else { Step::Delete(format!("/p/{n}").into()) };
            plan.push(c, c.to_string(), 0, step, false);
        }
        let ticked = |p: &Plan| p.selected().map(|i| i.category).collect::<Vec<_>>();

        plan.select_side(Side::Steam);
        assert_eq!(ticked(&plan), ["Steam shortcut", "Steam artwork", "Proton prefix", "Shader cache", "Proton setting"]);
        plan.select_side(Side::Wine);
        assert_eq!(ticked(&plan), ["Menu entry", "Wine prefix"], "icon kept: the Steam shortcut may use it");
        plan.select_side(Side::All);
        assert_eq!(ticked(&plan), cats);

        plan.items.retain(|i| i.category != "Steam shortcut");
        plan.select_side(Side::Wine);
        assert_eq!(ticked(&plan), ["Menu entry", "Icon", "Wine prefix"], "no shortcut left to use the icon");
    }

    #[test]
    fn validates() {
        let (_t, env) = setup();
        assert!(validate_exe(&env, &env.libraries[0].join("nope.exe")).is_err());
        fs::write(env.libraries[0].join("loose.exe"), "").unwrap();
        assert!(validate_exe(&env, &env.libraries[0].join("loose.exe")).is_err(), "root would be the library itself");
        fs::write(env.libraries[0].join("My Game/run.sh"), "").unwrap();
        assert!(validate_exe(&env, &env.libraries[0].join("My Game/run.sh")).is_err(), "not executable");
    }

    #[test]
    fn launch_option_quoting() {
        let (_t, mut env) = setup();
        env.sandbox_script = PathBuf::from("/home/u/.local/share/gamma/sandbox-game.sh");
        assert_eq!(sandbox_launch_options(&env), "/home/u/.local/share/gamma/sandbox-game.sh %command%");
        env.sandbox_script = PathBuf::from("/home/u/my files/sandbox-game.sh");
        assert_eq!(sandbox_launch_options(&env), "'/home/u/my files/sandbox-game.sh' %command%");
    }
}
