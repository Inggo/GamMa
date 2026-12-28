//! Building the game list from what is on disk.
//!
//! There is no GamMa database: a game *is* whatever points at its folder: a
//! menu entry, a Steam shortcut, or simply a folder under the game library.
//! [`scan`] collects those and groups them by game root, so GamMa, other
//! tools and hand edits can never disagree about what exists.
//!
//! Scanning comes in two steps so a slow disk can't hold up the list:
//! [`scan_quick`] reads only GamMa's, the menu's and Steam's own files and
//! never touches a game's folder; [`check`] then fills in one game's
//! [`Details`] (does the folder and each exe exist, folder sizes, icon) and
//! [`find_leftovers`] runs last. The GUI shows the quick list at once and
//! fills in details in the background. Games on a network mount
//! ([`util::on_network`]) are left unchecked until someone opens them.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use crate::desktop::{self, DesktopFile};
use crate::env::Env;
use crate::naming;
use crate::steam::{self, Sandbox, Shortcut, ShortcutsFile, Steam};
use crate::util;

#[derive(Debug, Clone)]
pub enum LauncherKind {
    Menu { file: PathBuf },
    Steam { appid: u32, vdf: PathBuf, user: PathBuf },
}

/// One way of starting the game.
#[derive(Debug, Clone)]
pub struct Launcher {
    pub kind: LauncherKind,
    pub name: String,
    pub exe: PathBuf,
    pub icon: String,
    pub sandbox: Sandbox,
}

impl Launcher {
    pub fn is_exe(&self) -> bool {
        self.exe.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe"))
    }
    pub fn appid(&self) -> Option<u32> {
        match self.kind {
            LauncherKind::Steam { appid, .. } => Some(appid),
            _ => None,
        }
    }
    pub fn kind_label(&self) -> &'static str {
        match self.kind {
            LauncherKind::Menu { .. } => "Menu",
            LauncherKind::Steam { .. } => "Steam",
        }
    }
}

/// Steam-side state of one shortcut.
#[derive(Debug, Clone)]
pub struct SteamInfo {
    pub appid: u32,
    pub tool: Option<String>,
    pub compatdata: Option<PathBuf>,
    pub art: Vec<PathBuf>,
}

/// A folder on disk with a size (computed during the scan).
#[derive(Debug, Clone)]
pub struct DataDir {
    pub label: &'static str,
    pub path: PathBuf,
    pub size: u64,
}

/// What [`check`] finds out about a game by looking at the disk. The GUI
/// draws from this and never touches the files itself.
#[derive(Debug, Clone, Default)]
pub struct Details {
    pub root_exists: bool,
    /// Whether each launcher's exe exists, in the order of `Game::launchers`.
    pub exe_exists: Vec<bool>,
    /// Save folders and Wine/Proton prefixes, with sizes.
    pub data: Vec<DataDir>,
    /// Best icon to show, if any resolves to a PNG or SVG.
    pub icon: Option<PathBuf>,
    /// `game_saves/<name>/last-launch.log` exists.
    pub has_log: bool,
    /// `game_saves/<name>` exists.
    pub has_save_dir: bool,
}

#[derive(Debug, Clone)]
pub struct Game {
    pub root: PathBuf,
    pub name: String,
    pub launchers: Vec<Launcher>,
    pub steam: Vec<SteamInfo>,
    /// `game_saves/<name>`, whether or not it exists yet.
    pub save_name: String,
    /// Steam has a global "Steam Play for all titles" tool (appid 0), so a
    /// shortcut without its own mapping still gets Proton.
    pub steam_default_tool: bool,
    /// The game folder is on a network mount: not checked in the background.
    pub network: bool,
    /// `None` until [`check`] has run for this game.
    pub details: Option<Details>,
}

impl Game {
    pub fn has_menu(&self) -> bool {
        self.launchers.iter().any(|l| matches!(l.kind, LauncherKind::Menu { .. }))
    }
    pub fn has_steam(&self) -> bool {
        self.launchers.iter().any(|l| matches!(l.kind, LauncherKind::Steam { .. }))
    }
    pub fn is_set_up(&self) -> bool {
        !self.launchers.is_empty()
    }
    /// Worst isolation among the launchers.
    pub fn sandbox(&self) -> Sandbox {
        let s: Vec<Sandbox> = self.launchers.iter().map(|l| l.sandbox).collect();
        if s.contains(&Sandbox::None) {
            Sandbox::None
        } else if s.contains(&Sandbox::NetworkOnly) {
            Sandbox::NetworkOnly
        } else {
            Sandbox::Full
        }
    }
    /// `None` while unchecked.
    pub fn root_exists(&self) -> Option<bool> {
        self.details.as_ref().map(|d| d.root_exists)
    }
    /// Known not to exist (an unchecked folder may still be there).
    pub fn root_gone(&self) -> bool {
        self.root_exists() == Some(false)
    }
    pub fn data(&self) -> &[DataDir] {
        self.details.as_ref().map(|d| d.data.as_slice()).unwrap_or_default()
    }
    pub fn icon(&self) -> Option<&Path> {
        self.details.as_ref().and_then(|d| d.icon.as_deref())
    }
    /// An exe that exists, preferring menu launchers (native ones), for
    /// "Play" and for setting up missing launchers. From [`Details`]: `None`
    /// while unchecked.
    pub fn primary_exe(&self) -> Option<&Path> {
        let d = self.details.as_ref()?;
        pick_exe(self.launchers.iter().zip(&d.exe_exists).filter(|(_, e)| **e).map(|(l, _)| l))
    }
    /// [`Game::primary_exe`] by looking at the disk now, for worker threads.
    pub fn find_exe(&self) -> Option<&Path> {
        pick_exe(self.launchers.iter().filter(|l| l.exe.is_file()))
    }
    /// From [`Details`]: empty while unchecked.
    pub fn missing_exes(&self) -> Vec<&Path> {
        let Some(d) = &self.details else { return vec![] };
        self.launchers.iter().zip(&d.exe_exists).filter(|(_, e)| !**e).map(|(l, _)| l.exe.as_path()).collect()
    }
    pub fn save_dir(&self, env: &Env) -> PathBuf {
        env.saves_dir.join(&self.save_name)
    }
    pub fn last_launch_log(&self, env: &Env) -> PathBuf {
        self.save_dir(env).join("last-launch.log")
    }
    /// The slug used for icon and menu file names: from an existing GamMa
    /// menu entry if there is one, else from the name.
    pub fn slug(&self) -> String {
        self.launchers
            .iter()
            .find_map(|l| match &l.kind {
                LauncherKind::Menu { file } => Some(naming::slug_from_desktop(file)),
                _ => None,
            })
            .unwrap_or_else(|| naming::slugify(&self.name))
    }
    pub fn problems(&self) -> Vec<String> {
        let mut p = Vec::new();
        if self.root_gone() {
            p.push("game folder is gone".into());
        } else {
            for e in self.missing_exes() {
                p.push(format!("missing {}", e.display()));
            }
        }
        match self.sandbox() {
            Sandbox::Full => {}
            s => p.push(s.label().into()),
        }
        for id in self.missing_proton() {
            p.push(format!("Steam shortcut {id} runs an .exe but has no Proton set"));
        }
        p
    }
    /// Steam shortcuts that run an .exe with no compatibility tool at all
    /// (Steam would try to run the .exe natively and fail).
    pub fn missing_proton(&self) -> Vec<u32> {
        if self.steam_default_tool {
            return vec![];
        }
        self.steam
            .iter()
            .filter(|s| s.tool.is_none() && self.launchers.iter().any(|l| l.appid() == Some(s.appid) && l.is_exe()))
            .map(|s| s.appid)
            .collect()
    }
}

/// Something with no game behind it any more.
#[derive(Debug, Clone)]
pub struct Leftover {
    pub what: String,
    pub path: PathBuf,
    pub size: u64,
    /// For compat-mapping leftovers there is no path to delete.
    pub compat_appid: Option<u32>,
    /// For Steam appid leftovers: what the appid last launched, from
    /// Steam's logs (or "origin unknown").
    pub origin: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct Library {
    pub games: Vec<Game>,
    pub leftovers: Vec<Leftover>,
    pub steam_root: Option<PathBuf>,
    pub tools: Vec<String>,
    pub default_tool: String,
    pub errors: Vec<String>,
}

impl Library {
    pub fn game(&self, root: &Path) -> Option<&Game> {
        self.games.iter().find(|g| g.root == root)
    }
    /// Games still waiting for [`check`] that the background pass should do
    /// (not the ones on a network mount).
    pub fn unchecked_local(&self) -> Vec<Game> {
        self.games.iter().filter(|g| g.details.is_none() && !g.network).cloned().collect()
    }
    /// Store [`check`]'s result. Ignored if the game is no longer listed.
    pub fn set_details(&mut self, root: &Path, d: Details) {
        if let Some(g) = self.games.iter_mut().find(|g| g.root == root) {
            g.details = Some(d);
        }
    }
}

fn pick_exe<'a>(ls: impl Iterator<Item = &'a Launcher>) -> Option<&'a Path> {
    let mut ls: Vec<&Launcher> = ls.collect();
    ls.sort_by_key(|l| (matches!(l.kind, LauncherKind::Steam { .. }), l.is_exe()));
    ls.first().map(|l| l.exe.as_path())
}

/// The whole scan in one go, except games on a network mount (left
/// unchecked): [`scan_quick`], [`check`] for every other game, then
/// [`find_leftovers`]. What the CLI and tests use.
pub fn scan(env: &Env) -> Library {
    let mut lib = scan_quick(env);
    for g in lib.unchecked_local() {
        let d = check(env, &g);
        lib.set_details(&g.root, d);
    }
    lib.leftovers = find_leftovers(env, &lib);
    lib
}

/// Every game, from GamMa's settings, menu entries, Steam's files and the
/// local game libraries, without touching any game's folder: no
/// [`Details`] and no leftovers yet. Libraries on a network mount aren't
/// listed here; [`network_library_games`] does that.
pub fn scan_quick(env: &Env) -> Library {
    let mut lib = Library::default();
    let steam = Steam::find(env);
    if let Some(s) = &steam {
        lib.steam_root = Some(s.root.clone());
        lib.tools = s.tool_choices();
        lib.default_tool = s.default_tool();
    }
    let libraries = env.library_roots();
    if let Some(e) = &env.settings_error {
        lib.errors.push(e.clone());
    }
    let mut by_root: BTreeMap<PathBuf, Vec<Launcher>> = BTreeMap::new();

    // 1. Steam shortcuts (every user, every install)
    let mut all_shortcuts: Vec<(Shortcut, PathBuf)> = Vec::new();
    for vdf in steam::all_shortcut_files(env) {
        match ShortcutsFile::load(&vdf) {
            Ok(f) => {
                let user = vdf.parent().and_then(Path::parent).unwrap_or(Path::new("/")).to_path_buf();
                all_shortcuts.extend(f.entries().into_iter().map(|s| (s, user.clone())));
            }
            Err(e) => lib.errors.push(format!("{e:#}")),
        }
    }
    for (s, user) in &all_shortcuts {
        if s.exe.as_os_str().is_empty() {
            continue;
        }
        let exe = util::resolve(&s.exe);
        let root = naming::game_root(&exe, &libraries);
        by_root.entry(root).or_default().push(Launcher {
            kind: LauncherKind::Steam { appid: s.appid, vdf: s.vdf.clone(), user: user.clone() },
            name: s.name.clone(),
            exe,
            icon: s.icon.clone(),
            sandbox: Sandbox::classify(&s.launch_options, &env.sandbox_script),
        });
    }

    // 2. menu entries: sandboxed ones name their exe; others only count if
    //    they point into a library or a game found above
    let entries: Vec<DesktopFile> = desktop::read_all(&env.apps_dir).into_iter().filter(|d| !d.is_steam_store_entry()).collect();
    let sandbox_script = util::resolve(&env.sandbox_script);
    let mut unsandboxed = Vec::new();
    for d in entries {
        let args = d.args();
        let via_sandbox = args.first().is_some_and(|a| util::resolve(Path::new(a)) == sandbox_script);
        if via_sandbox && args.len() >= 2 {
            let exe = util::resolve(Path::new(&args[1]));
            let root = naming::game_root(&exe, &libraries);
            by_root.entry(root).or_default().push(menu_launcher(&d, exe, Sandbox::Full));
        } else {
            unsandboxed.push(d);
        }
    }
    let known: Vec<PathBuf> = by_root.keys().cloned().collect();
    for d in unsandboxed {
        let target = known.iter().find(|r| d.points_into(r)).cloned().or_else(|| library_root_of(&d, &libraries));
        if let Some(root) = target {
            let exe = d.args().into_iter().find(|a| util::is_inside(Path::new(a), &root)).map(PathBuf::from).unwrap_or_default();
            let sandbox = Sandbox::classify(&d.exec, &env.sandbox_script);
            by_root.entry(root).or_default().push(menu_launcher(&d, exe, sandbox));
        }
    }

    // 3. library folders nobody points at yet (a nested library is not a
    //    game of the library it sits in)
    for dir in libraries.iter().filter(|l| !util::on_network(l)) {
        for root in library_folders(dir, &libraries) {
            by_root.entry(root).or_default();
        }
    }

    // 4. assemble
    let mapping = steam.as_ref().map(Steam::compat_mapping).unwrap_or_default();
    for (root, launchers) in by_root {
        if root.as_os_str().is_empty() || libraries.contains(&root) || root == Path::new("/") {
            continue;
        }
        let name = launchers
            .iter()
            .find(|l| matches!(l.kind, LauncherKind::Menu { .. }) && !l.name.is_empty())
            .or_else(|| launchers.iter().find(|l| !l.name.is_empty()))
            .map(|l| l.name.clone())
            .unwrap_or_else(|| naming::display_name_from(&root.file_name().unwrap_or_default().to_string_lossy()));
        let save_name = root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();

        let network = util::on_network(&root);
        let mut steam_info = Vec::new();
        for l in &launchers {
            if let LauncherKind::Steam { appid, user, .. } = &l.kind {
                let compat = steam.as_ref().map(|s| s.compatdata(*appid)).filter(|p| p.exists());
                steam_info.push(SteamInfo {
                    appid: *appid,
                    tool: mapping.get(&appid.to_string()).cloned(),
                    compatdata: compat,
                    art: steam::grid_art(user, *appid),
                });
            }
        }

        lib.games.push(Game {
            root,
            name,
            launchers,
            steam: steam_info,
            save_name,
            steam_default_tool: mapping.contains_key("0"),
            network,
            details: None,
        });
    }
    lib.games.sort_by_key(|g| g.name.to_lowercase());
    lib
}

/// Folders directly inside a library, minus libraries nested in it.
fn library_folders(dir: &Path, libraries: &[PathBuf]) -> Vec<PathBuf> {
    let Ok(rd) = fs::read_dir(dir) else { return vec![] };
    rd.flatten().map(|e| e.path()).filter(|p| p.is_dir() && !libraries.contains(&util::resolve(p))).collect()
}

/// Folders in libraries on a network mount that `lib` doesn't list yet, as
/// new (unchecked) games. Slow when the server is; run it off the UI thread.
pub fn network_library_games(env: &Env, lib: &Library) -> Vec<Game> {
    let libraries = env.library_roots();
    let mut out = Vec::new();
    for dir in libraries.iter().filter(|l| util::on_network(l)) {
        for root in library_folders(dir, &libraries) {
            if lib.game(&root).is_none() {
                let save_name = root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                out.push(Game {
                    name: naming::display_name_from(&save_name),
                    root,
                    launchers: vec![],
                    steam: vec![],
                    save_name,
                    steam_default_tool: false,
                    network: true,
                    details: None,
                });
            }
        }
    }
    out
}

/// Look at one game on disk: its folder and exes, save folders and
/// prefixes with their sizes, its icon. Slow for big prefixes or a busy
/// network mount, so it runs off the UI thread.
pub fn check(env: &Env, g: &Game) -> Details {
    let mut data = Vec::new();
    let saves = g.save_dir(env);
    let has_save_dir = saves.is_dir();
    if has_save_dir {
        data.push(DataDir { label: "Saves", size: util::dir_size(&saves), path: saves.clone() });
    }
    let prefix = env.prefixes_dir.join(&g.save_name);
    if prefix.is_dir() {
        data.push(DataDir { label: "Wine prefix", size: util::dir_size(&prefix), path: prefix });
    }
    for s in &g.steam {
        if let Some(c) = &s.compatdata {
            data.push(DataDir { label: "Proton prefix", size: util::dir_size(c), path: c.clone() });
        }
    }
    let icon = g.launchers.iter().find_map(|l| crate::icon::resolve(env, &l.icon)).or_else(|| {
        Some(env.game_icons_dir.join(format!("{}.png", g.slug()))).filter(|p| p.is_file())
    });
    Details {
        root_exists: g.root.is_dir(),
        exe_exists: g.launchers.iter().map(|l| l.exe.is_file()).collect(),
        data,
        icon,
        has_log: g.last_launch_log(env).is_file(),
        has_save_dir,
    }
}

/// The library game folder an (unsandboxed) entry's `Exec=` or `Path=`
/// points into, if any. Pointing at a library itself doesn't count.
fn library_root_of(d: &DesktopFile, libraries: &[PathBuf]) -> Option<PathBuf> {
    let mut paths: Vec<String> = d.args().into_iter().filter(|a| a.starts_with('/')).collect();
    paths.push(d.workdir.clone());
    paths.iter().find_map(|p| {
        let p = util::resolve(Path::new(p));
        let lib = libraries.iter().filter(|l| p.starts_with(l) && p != **l).max_by_key(|l| l.components().count())?;
        let first = p.strip_prefix(lib).ok()?.components().next()?;
        Some(lib.join(first.as_os_str()))
    })
}

fn menu_launcher(d: &DesktopFile, exe: PathBuf, sandbox: Sandbox) -> Launcher {
    Launcher { kind: LauncherKind::Menu { file: d.path.clone() }, name: d.name.clone(), exe, icon: d.icon.clone(), sandbox }
}

/// Saves, prefixes, icons, artwork and Proton settings no game uses. Run
/// after [`check`]: a game that's still unchecked counts as alive, so its
/// data is never offered for deletion. Reads Steam's files again rather than
/// trusting `lib`, which may be from before an edit.
pub fn find_leftovers(env: &Env, lib: &Library) -> Vec<Leftover> {
    let steam = Steam::find(env);
    let steam = steam.as_ref();
    let mapping = steam.map(Steam::compat_mapping).unwrap_or_default();
    let mapping = &mapping;
    let mut shortcuts: Vec<Shortcut> = Vec::new();
    for vdf in steam::all_shortcut_files(env) {
        if let Ok(f) = ShortcutsFile::load(&vdf) {
            shortcuts.extend(f.entries());
        }
    }
    let mut out = Vec::new();
    let live_games: Vec<&Game> = lib.games.iter().filter(|g| !g.root_gone()).collect();
    let save_names: BTreeSet<&str> = live_games.iter().map(|g| g.save_name.as_str()).collect();

    // save folders / Wine prefixes no existing game uses
    for (dir, what) in [(&env.saves_dir, "Save folder"), (&env.prefixes_dir, "Wine prefix")] {
        let Ok(rd) = fs::read_dir(dir) else { continue };
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if e.path().is_dir() && !save_names.contains(name.as_str()) {
                out.push(Leftover { what: what.into(), size: util::dir_size(&e.path()), path: e.path(), compat_appid: None, origin: None });
            }
        }
    }

    // GamMa icons nothing uses
    // (an icon path on a network mount isn't looked at: it can't be one of GamMa's)
    let used_icons: BTreeSet<PathBuf> = lib
        .games
        .iter()
        .flat_map(|g| g.launchers.iter().filter(|l| !util::on_network(Path::new(&l.icon))).filter_map(|l| crate::icon::resolve(env, &l.icon)))
        .collect();
    let slugs: BTreeSet<String> = live_games.iter().map(|g| g.slug()).collect();
    if let Ok(rd) = fs::read_dir(&env.game_icons_dir) {
        for e in rd.flatten() {
            let p = e.path();
            let stem = p.file_stem().unwrap_or_default().to_string_lossy().into_owned();
            if !used_icons.contains(&p) && !slugs.contains(&stem) {
                out.push(Leftover { what: "Icon".into(), size: util::dir_size(&p), path: p, compat_appid: None, origin: None });
            }
        }
    }

    // Steam: art, Proton prefixes and compat mappings for shortcut appids
    // that no longer exist (store appids are never touched)
    if let Some(steam) = steam {
        let live: BTreeSet<u32> = shortcuts.iter().map(|s| s.appid).collect();
        let history = steam.launch_history();
        let origin = |id: u32| Some(steam::LaunchRecord::describe(history.get(&id)));
        for user in steam.users() {
            let Ok(rd) = fs::read_dir(steam::grid_dir(&user)) else { continue };
            for e in rd.flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                if let Some(id) = steam::grid_file_appid(&name)
                    && steam::is_shortcut_appid(id) && !live.contains(&id) {
                        out.push(Leftover { what: "Steam artwork".into(), size: util::dir_size(&e.path()), path: e.path(), compat_appid: None, origin: origin(id) });
                    }
            }
        }
        if let Ok(rd) = fs::read_dir(steam.root.join("steamapps/compatdata")) {
            for e in rd.flatten() {
                let id: Option<u32> = e.file_name().to_string_lossy().parse().ok();
                if let Some(id) = id.filter(|id| steam::is_shortcut_appid(*id) && !live.contains(id)) {
                    out.push(Leftover { what: format!("Proton prefix ({id})"), size: util::dir_size(&e.path()), path: e.path(), compat_appid: None, origin: origin(id) });
                    let sc = steam.shadercache(id);
                    if sc.exists() {
                        out.push(Leftover { what: format!("Shader cache ({id})"), size: util::dir_size(&sc), path: sc, compat_appid: None, origin: origin(id) });
                    }
                }
            }
        }
        for (id, tool) in mapping {
            if let Ok(id) = id.parse::<u32>()
                && steam::is_shortcut_appid(id) && !live.contains(&id) {
                    out.push(Leftover {
                        what: format!("Proton setting {tool} ({id})"),
                        path: steam.config_vdf(),
                        size: 0,
                        compat_appid: Some(id),
                        origin: origin(id),
                    });
                }
        }
    }
    out
}

/// Games whose game folder (and so the name of their save folder and Wine
/// prefix) would change if `libraries` (resolved) were the library list.
/// Returns (game name, current root, new root).
pub fn root_changes(lib: &Library, libraries: &[PathBuf]) -> Vec<(String, PathBuf, PathBuf)> {
    let mut out = Vec::new();
    for g in &lib.games {
        let new = g.launchers.iter().filter(|l| !l.exe.as_os_str().is_empty()).map(|l| naming::game_root(&l.exe, libraries)).find(|r| *r != g.root);
        if let Some(new) = new {
            out.push((g.name.clone(), g.root.clone(), new));
        }
    }
    out
}

/// Things a game folder could be launched with: `.exe`, `.sh`, and
/// executable files, up to two levels down. Best guesses first.
pub fn exe_candidates(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![(root.to_path_buf(), 0)];
    while let Some((dir, depth)) = stack.pop() {
        let Ok(rd) = fs::read_dir(&dir) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            let name = e.file_name().to_string_lossy().to_lowercase();
            if p.is_dir() {
                if depth < 2 && !name.ends_with("_data") && name != "lib" && name != "renpy" && name != "monobleedingedge" {
                    stack.push((p, depth + 1));
                }
                continue;
            }
            let skip = ["unitycrashhandler", "unins", "crashpad", "vc_redist", "dxsetup", "notification_helper"];
            if skip.iter().any(|s| name.starts_with(s)) {
                continue;
            }
            if name.ends_with(".exe") || name.ends_with(".sh") || (util::is_executable(&p) && !name.contains('.')) {
                out.push(p);
            }
        }
    }
    // shallow first, native launchers before .exe
    out.sort_by_key(|p| (p.components().count(), p.extension().is_some_and(|e| e == "exe"), p.clone()));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fake machine: a library with three games, menu entries, a Steam
    /// install with one user and shortcuts.
    fn fixture() -> (tempfile::TempDir, Env) {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        let env = Env::new(&base.join("home"), &base.join("games"));
        fs::create_dir_all(env.sandbox_script.parent().unwrap()).unwrap();
        fs::write(&env.sandbox_script, "#!/bin/sh\n").unwrap();
        for g in ["Lanterns", "Star Harbor", "NotSetUp"] {
            fs::create_dir_all(env.libraries[0].join(g)).unwrap();
        }
        fs::write(env.libraries[0].join("Lanterns/Lanterns.sh"), "").unwrap();
        fs::write(env.libraries[0].join("Lanterns/Lanterns.exe"), "").unwrap();
        fs::write(env.libraries[0].join("Star Harbor/SH.exe"), "").unwrap();

        desktop::write_game_entry(
            &env.apps_dir.join("lanterns.games.desktop"),
            "Lanterns",
            &env.sandbox_script,
            &env.libraries[0].join("Lanterns/Lanterns.sh"),
            None,
        )
        .unwrap();
        fs::write(env.apps_dir.join("steamgame.desktop"), "[Desktop Entry]\nName=X\nExec=steam steam://rungameid/1\n").unwrap();

        let root = &env.steam_roots[0];
        fs::create_dir_all(root.join("config")).unwrap();
        fs::write(
            root.join("config/config.vdf"),
            "\"InstallConfigStore\"\n{\n\t\"CompatToolMapping\"\n\t{\n\t\t\"4000000000\"\n\t\t{\n\t\t\t\"name\"\t\t\"GE-Old\"\n\t\t}\n\t}\n}\n",
        )
        .unwrap();
        let user = root.join("userdata/123");
        let mut f = ShortcutsFile::load(&steam::shortcuts_path(&user)).unwrap();
        let sb = format!("{} %command%", env.sandbox_script.display());
        f.upsert("Lanterns", &env.libraries[0].join("Lanterns/Lanterns.exe"), None, &sb);
        f.upsert("Star Harbor", &env.libraries[0].join("Star Harbor/SH.exe"), None, "unshare -r -n %command%");
        f.upsert("Gone", &base.join("elsewhere/Gone/Gone.exe"), None, &sb);
        f.save().unwrap();

        fs::create_dir_all(env.saves_dir.join("Lanterns")).unwrap();
        fs::create_dir_all(env.saves_dir.join("ubuntu12_32")).unwrap();
        fs::create_dir_all(steam::grid_dir(&user)).unwrap();
        fs::write(steam::grid_dir(&user).join("4000000000p.png"), "x").unwrap();
        fs::write(steam::grid_dir(&user).join("1234567_hero.png"), "x").unwrap();
        (tmp, env)
    }

    #[test]
    fn groups_launchers_by_root() {
        let (_t, env) = fixture();
        let lib = scan(&env);
        let names: Vec<&str> = lib.games.iter().map(|g| g.name.as_str()).collect();
        assert_eq!(names, ["Gone", "Lanterns", "Not Set Up", "Star Harbor"]);

        let lanterns = lib.games.iter().find(|g| g.name == "Lanterns").unwrap();
        assert_eq!(lanterns.launchers.len(), 2);
        assert!(lanterns.has_menu() && lanterns.has_steam());
        assert_eq!(lanterns.sandbox(), Sandbox::Full);
        assert_eq!(lanterns.primary_exe().unwrap().file_name().unwrap(), "Lanterns.sh");
        assert_eq!(lanterns.data().len(), 1);
        assert_eq!(lanterns.slug(), "lanterns");

        let hf = lib.games.iter().find(|g| g.name == "Star Harbor").unwrap();
        assert_eq!(hf.sandbox(), Sandbox::NetworkOnly);
        assert!(hf.problems().iter().any(|p| p.contains("no Proton")));

        let gone = lib.games.iter().find(|g| g.name == "Gone").unwrap();
        assert_eq!(gone.root_exists(), Some(false));

        assert!(!lib.games.iter().find(|g| g.name == "Not Set Up").unwrap().is_set_up());
    }

    #[test]
    fn finds_leftovers_but_not_store_art() {
        let (_t, env) = fixture();
        let lib = scan(&env);
        let what: Vec<String> = lib.leftovers.iter().map(|l| format!("{}:{}", l.what, l.path.file_name().unwrap().to_string_lossy())).collect();
        assert!(what.contains(&"Save folder:ubuntu12_32".to_string()), "{what:?}");
        assert!(what.contains(&"Steam artwork:4000000000p.png".to_string()), "{what:?}");
        assert!(what.iter().any(|w| w.starts_with("Proton setting GE-Old (4000000000)")), "{what:?}");
        assert!(!what.iter().any(|w| w.contains("1234567")), "store art must not be a leftover");
        assert!(!what.iter().any(|w| w.contains("Save folder:Lanterns")));
    }

    #[test]
    fn leftover_origin_from_steam_log() {
        let (_t, env) = fixture();
        let root = &env.steam_roots[0];
        fs::create_dir_all(root.join("steamapps/compatdata/4000000000")).unwrap();
        fs::create_dir_all(root.join("steamapps/compatdata/4000000001")).unwrap();
        fs::create_dir_all(root.join("logs")).unwrap();
        fs::write(
            root.join("logs/gameprocess_log.txt"),
            "[2026-05-06 07:08:09] AppID 1 adding PID 2 as a tracked process \"/s/reaper SteamLaunch AppId=4000000000 -- \"/gone/Old Game/Old.exe\"\"\n",
        )
        .unwrap();
        let lib = scan(&env);
        let origin = |what: &str| lib.leftovers.iter().find(|l| l.what == what).and_then(|l| l.origin.clone()).unwrap();
        assert_eq!(origin("Proton prefix (4000000000)"), "last launched 2026-05-06: /gone/Old Game/Old.exe, no longer exists");
        assert!(origin("Proton prefix (4000000001)").contains("unknown"));
        assert!(origin("Proton setting GE-Old (4000000000)").contains("Old.exe"));
        assert!(lib.leftovers.iter().filter(|l| l.what == "Save folder").all(|l| l.origin.is_none()));
        let plan = crate::ops::leftovers_plan(&lib);
        assert!(plan.items.iter().any(|i| i.detail.as_deref().is_some_and(|d| d.contains("Old.exe"))));
    }

    #[test]
    fn several_libraries() {
        let (t, mut env) = fixture();
        let base = t.path().canonicalize().unwrap();
        // a second library with a game in a subfolder, and a library nested in it
        let second = base.join("Drive/Games");
        fs::create_dir_all(second.join("Space Game/bin")).unwrap();
        fs::write(second.join("Space Game/bin/space.sh"), "").unwrap();
        fs::create_dir_all(second.join("Nested/Inner Game")).unwrap();
        let mut f = ShortcutsFile::load(&steam::shortcuts_path(&env.steam_roots[0].join("userdata/123"))).unwrap();
        f.upsert("Space", &second.join("Space Game/bin/space.sh"), None, "");
        f.save().unwrap();

        // before: Space Game isn't in a library, so its root is the exe's folder
        let lib = scan(&env);
        assert!(lib.game(&second.join("Space Game/bin")).is_some());
        let new_libs = vec![env.libraries[0].clone(), second.clone(), second.join("Nested")];
        let changes = root_changes(&lib, &new_libs);
        assert_eq!(changes, vec![("Space".to_string(), second.join("Space Game/bin"), second.join("Space Game"))]);

        env.libraries = new_libs;
        let lib = scan(&env);
        let roots: Vec<&Path> = lib.games.iter().map(|g| g.root.as_path()).collect();
        assert!(roots.contains(&second.join("Space Game").as_path()), "{roots:?}");
        assert!(roots.contains(&second.join("Nested/Inner Game").as_path()), "{roots:?}");
        assert!(!roots.contains(&second.join("Nested").as_path()), "a nested library is not a game: {roots:?}");
        assert!(lib.game(&env.libraries[0].join("Lanterns")).is_some());
        assert_eq!(lib.game(&second.join("Space Game")).unwrap().save_name, "Space Game");
        assert!(root_changes(&lib, &env.library_roots()).is_empty());
    }

    #[test]
    fn exe_candidates_prefer_native() {
        let (_t, env) = fixture();
        let c = exe_candidates(&env.libraries[0].join("Lanterns"));
        let names: Vec<_> = c.iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect();
        assert_eq!(names, ["Lanterns.sh", "Lanterns.exe"]);
    }
}
