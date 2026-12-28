//! The Steam install: where things are, non-Steam shortcuts, Proton tools,
//! artwork, and stopping/starting the client.
//!
//! Steam keeps `shortcuts.vdf` and `config.vdf` in memory and writes them
//! back on exit, so any edit made while it runs is silently lost. Every write
//! here assumes the caller already made sure Steam is closed
//! ([`is_running`] / [`shutdown`]).

use anyhow::{Context, Result, bail};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use crate::env::Env;
use crate::util::{self, unquote};
use crate::vdf::{self, Map, Value};

#[derive(Debug, Clone)]
pub struct Steam {
    pub root: PathBuf,
}

impl Steam {
    pub fn find(env: &Env) -> Option<Steam> {
        env.steam_roots
            .iter()
            .find(|r| r.join("config/config.vdf").is_file())
            .map(|r| Steam { root: util::resolve(r) })
    }

    pub fn config_vdf(&self) -> PathBuf {
        self.root.join("config/config.vdf")
    }

    /// `userdata/<id>` dirs (id 0 is Steam's anonymous placeholder).
    pub fn users(&self) -> Vec<PathBuf> {
        let Ok(rd) = fs::read_dir(self.root.join("userdata")) else { return vec![] };
        let mut v: Vec<PathBuf> = rd
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.is_dir()
                    && p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n != "0" && n.bytes().all(|b| b.is_ascii_digit()))
            })
            .collect();
        v.sort();
        v
    }

    /// The user to add shortcuts for: `wanted` if given, else the one whose
    /// `localconfig.vdf` changed last (the account that logged in last).
    pub fn user(&self, wanted: Option<&str>) -> Result<PathBuf> {
        let mut users = self.users();
        if let Some(w) = wanted {
            users.retain(|u| u.file_name().is_some_and(|n| n == w));
        }
        let mtime = |u: &PathBuf| fs::metadata(u.join("config/localconfig.vdf")).and_then(|m| m.modified()).ok();
        users
            .into_iter()
            .max_by_key(mtime)
            .with_context(|| format!("no Steam user found{}", wanted.map(|w| format!(" with id {w}")).unwrap_or_default()))
    }

    /// Custom compatibility tools (`compatibilitytools.d`), newest first, by
    /// the internal name Steam's config uses.
    pub fn custom_tools(&self) -> Vec<String> {
        let Ok(rd) = fs::read_dir(self.root.join("compatibilitytools.d")) else { return vec![] };
        let mut tools: Vec<(std::time::SystemTime, String)> = rd
            .flatten()
            .filter_map(|e| {
                let text = fs::read_to_string(e.path().join("compatibilitytool.vdf")).ok()?;
                let name = tool_internal_name(&text)?;
                let mtime = e.metadata().and_then(|m| m.modified()).ok()?;
                Some((mtime, name))
            })
            .collect();
        tools.sort_by_key(|t| std::cmp::Reverse(t.0));
        tools.into_iter().map(|(_, n)| n).collect()
    }

    /// What to offer in a Proton picker: custom tools, then Valve's.
    pub fn tool_choices(&self) -> Vec<String> {
        let mut v = self.custom_tools();
        v.push("proton_experimental".into());
        v
    }

    /// Default for new .exe games: newest custom tool, else Proton Experimental.
    pub fn default_tool(&self) -> String {
        self.custom_tools().into_iter().next().unwrap_or_else(|| "proton_experimental".into())
    }

    pub fn compat_mapping(&self) -> std::collections::BTreeMap<String, String> {
        fs::read_to_string(self.config_vdf()).map(|t| crate::compat::read(&t)).unwrap_or_default()
    }

    /// Map `appid` to `tool` in config.vdf (backing it up first).
    pub fn set_compat_tool(&self, appid: u32, tool: &str) -> Result<PathBuf> {
        let cfg = self.config_vdf();
        let text = fs::read_to_string(&cfg).with_context(|| format!("read {}", cfg.display()))?;
        let new = crate::compat::set(&text, appid, tool)?;
        let backup = util::backup_file(&cfg)?;
        util::write_atomic(&cfg, new.as_bytes())?;
        Ok(backup)
    }

    /// Drop `appid` from config.vdf. Returns whether there was an entry.
    pub fn remove_compat_tool(&self, appid: u32) -> Result<bool> {
        let cfg = self.config_vdf();
        let text = fs::read_to_string(&cfg).with_context(|| format!("read {}", cfg.display()))?;
        let Some(new) = crate::compat::remove(&text, appid) else { return Ok(false) };
        util::backup_file(&cfg)?;
        util::write_atomic(&cfg, new.as_bytes())?;
        Ok(true)
    }

    pub fn compatdata(&self, appid: u32) -> PathBuf {
        self.root.join("steamapps/compatdata").join(appid.to_string())
    }

    pub fn shadercache(&self, appid: u32) -> PathBuf {
        self.root.join("steamapps/shadercache").join(appid.to_string())
    }
}

/// What Steam's launch log says an appid last started.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchRecord {
    pub exe: PathBuf,
    /// `2026-01-02`: the day of the last launch in the log.
    pub date: String,
}

impl LaunchRecord {
    /// One line for a leftover: what it belonged to.
    pub fn describe(r: Option<&LaunchRecord>) -> String {
        match r {
            Some(r) => {
                let gone = if r.exe.exists() { "" } else { ", no longer exists" };
                format!("last launched {}: {}{gone}", r.date, r.exe.display())
            }
            None => "origin unknown (not in Steam's launch logs)".into(),
        }
    }
}

impl Steam {
    /// The last program each appid launched, from `logs/gameprocess_log*.txt`.
    /// Steam keeps only the current log and one `.previous` copy, so old
    /// appids are missing. Read-only, best effort: unreadable logs give an
    /// empty map.
    pub fn launch_history(&self) -> std::collections::BTreeMap<u32, LaunchRecord> {
        let mut out = std::collections::BTreeMap::new();
        // oldest first, so later launches overwrite earlier ones
        for f in ["logs/gameprocess_log.previous.txt", "logs/gameprocess_log.txt"] {
            if let Ok(bytes) = fs::read(self.root.join(f)) {
                parse_launch_log(&String::from_utf8_lossy(&bytes), &mut out);
            }
        }
        out
    }
}

/// Lines look like `[2026-01-02 10:00:00] AppID <64-bit id> adding PID 1 as a
/// tracked process "<command line>"`, where the command line holds
/// `... reaper SteamLaunch AppId=<appid> -- <runtime> -- <proton> <verb> <exe>`
/// (Proton) or `... AppId=<appid> -- <exe>` (native).
pub fn parse_launch_log(text: &str, out: &mut std::collections::BTreeMap<u32, LaunchRecord>) {
    const MARK: &str = "as a tracked process \"";
    for line in text.lines() {
        let Some(i) = line.find(MARK) else { continue };
        let cmd = &line[i + MARK.len()..];
        let words = shell_words(cmd.strip_suffix('"').unwrap_or(cmd));
        let Some(a) = words.iter().position(|w| w.starts_with("AppId=")) else { continue };
        let Ok(appid) = words[a]["AppId=".len()..].parse::<u32>() else { continue };
        let rest = &words[a + 1..];
        let exe = match rest.iter().position(|w| w.ends_with("/proton")) {
            Some(p) => rest.get(p + 2),
            None => rest.iter().find(|w| !w.starts_with('-') && !w.contains("SteamLinuxRuntime") && !w.ends_with("/_v2-entry-point")),
        };
        let Some(exe) = exe.filter(|e| e.starts_with('/')) else { continue };
        let date = line.strip_prefix('[').and_then(|l| l.get(..10)).unwrap_or_default().to_string();
        out.insert(appid, LaunchRecord { exe: PathBuf::from(exe), date });
    }
}

/// POSIX-shell-like word splitting: `'...'`, `"..."` with `\` escapes,
/// and backslashes outside quotes. Enough for Steam's logged command lines.
fn shell_words(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut have = false;
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '\'' => {
                have = true;
                for c in it.by_ref() {
                    if c == '\'' {
                        break;
                    }
                    cur.push(c);
                }
            }
            '"' => {
                have = true;
                while let Some(c) = it.next() {
                    match c {
                        '"' => break,
                        '\\' if matches!(it.peek(), Some('"' | '\\' | '$' | '`')) => cur.push(it.next().unwrap()),
                        c => cur.push(c),
                    }
                }
            }
            '\\' => {
                have = true;
                if let Some(n) = it.next() {
                    cur.push(n);
                }
            }
            c if c.is_whitespace() => {
                if have {
                    out.push(std::mem::take(&mut cur));
                    have = false;
                }
            }
            c => {
                cur.push(c);
                have = true;
            }
        }
    }
    if have {
        out.push(cur);
    }
    out
}

/// `"compat_tools" { "GE-Proton10-34" {` -> `GE-Proton10-34`.
fn tool_internal_name(text: &str) -> Option<String> {
    let after = &text[text.find("\"compat_tools\"")? + "\"compat_tools\"".len()..];
    let after = after.trim_start().strip_prefix('{')?.trim_start().strip_prefix('"')?;
    Some(after[..after.find('"')?].to_string())
}

pub fn shortcuts_path(user: &Path) -> PathBuf {
    user.join("config/shortcuts.vdf")
}

pub fn grid_dir(user: &Path) -> PathBuf {
    user.join("config/grid")
}

/// Library artwork files for `appid`: `<appid>.png`, `<appid>p.jpg`,
/// `<appid>_hero.png`, ... but not `<appid>0.png` (another appid).
pub fn grid_art(user: &Path, appid: u32) -> Vec<PathBuf> {
    let id = appid.to_string();
    let Ok(rd) = fs::read_dir(grid_dir(user)) else { return vec![] };
    let mut v: Vec<PathBuf> = rd
        .flatten()
        .filter(|e| {
            let n = e.file_name();
            let n = n.to_string_lossy();
            n.strip_prefix(&id).is_some_and(|rest| !rest.starts_with(|c: char| c.is_ascii_digit()))
        })
        .map(|e| e.path())
        .collect();
    v.sort();
    v
}

/// appid the art belongs to, from a grid file name.
pub fn grid_file_appid(name: &str) -> Option<u32> {
    let digits: String = name.chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok()
}

/// Steam computes a shortcut's appid from the quoted exe and its name; the
/// top bit marks it as a non-Steam shortcut.
pub fn shortcut_appid(quoted_exe: &str, name: &str) -> u32 {
    crc32fast::hash(format!("{quoted_exe}{name}").as_bytes()) | 0x8000_0000
}

/// Non-Steam shortcut appids have the top bit set; real store apps never do.
pub fn is_shortcut_appid(appid: u32) -> bool {
    appid & 0x8000_0000 != 0
}

/// For `steam://rungameid/<id>`.
pub fn rungameid(appid: u32) -> u64 {
    ((appid as u64) << 32) | 0x0200_0000
}

/// How a launcher is isolated, judged from its command line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sandbox {
    /// Runs through `sandbox-game.sh`.
    Full,
    /// The old `unshare -r -n %command%`: no network, but full home access.
    NetworkOnly,
    None,
}

impl Sandbox {
    pub fn classify(cmdline: &str, sandbox_script: &Path) -> Sandbox {
        let script_name = sandbox_script.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        if cmdline.contains(&*sandbox_script.to_string_lossy()) || (!script_name.is_empty() && cmdline.contains(&script_name)) {
            Sandbox::Full
        } else if cmdline.contains("unshare") && cmdline.split_whitespace().any(|t| {
            t == "--net" || (t.starts_with('-') && !t.starts_with("--") && t.contains('n'))
        }) {
            Sandbox::NetworkOnly
        } else {
            Sandbox::None
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Sandbox::Full => "sandboxed",
            Sandbox::NetworkOnly => "network blocked only",
            Sandbox::None => "not sandboxed",
        }
    }
}

/// One non-Steam shortcut, flattened out of the VDF map.
#[derive(Debug, Clone)]
pub struct Shortcut {
    pub vdf: PathBuf,
    pub appid: u32,
    pub name: String,
    pub exe: PathBuf,
    pub start_dir: String,
    pub icon: String,
    pub launch_options: String,
}

impl Shortcut {
    fn from_map(vdf: &Path, m: &Map) -> Shortcut {
        Shortcut {
            vdf: vdf.to_path_buf(),
            appid: m.get("appid").and_then(Value::as_int).unwrap_or(0) as u32,
            name: m.str("AppName").to_string(),
            exe: PathBuf::from(unquote(m.str("Exe"))),
            start_dir: unquote(m.str("StartDir")).to_string(),
            icon: m.str("icon").to_string(),
            launch_options: m.str("LaunchOptions").to_string(),
        }
    }
}

/// A loaded `shortcuts.vdf`.
pub struct ShortcutsFile {
    pub path: PathBuf,
    data: Map,
}

impl ShortcutsFile {
    /// Load, or start empty if the file doesn't exist yet.
    pub fn load(path: &Path) -> Result<Self> {
        let data = match fs::read(path) {
            Ok(b) => vdf::parse(&b).with_context(|| format!("parse {}", path.display()))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                Map(vec![("shortcuts".into(), Value::Map(Map::default()))])
            }
            Err(e) => return Err(e).with_context(|| format!("read {}", path.display())),
        };
        if data.get("shortcuts").and_then(Value::as_map).is_none() {
            bail!("{} has no shortcuts section", path.display());
        }
        Ok(Self { path: path.to_path_buf(), data })
    }

    fn list(&self) -> &Map {
        self.data.get("shortcuts").and_then(Value::as_map).expect("checked in load")
    }

    fn list_mut(&mut self) -> &mut Map {
        match self.data.get_mut("shortcuts") {
            Some(Value::Map(m)) => m,
            _ => unreachable!("checked in load"),
        }
    }

    pub fn entries(&self) -> Vec<Shortcut> {
        self.list().values().filter_map(Value::as_map).map(|m| Shortcut::from_map(&self.path, m)).collect()
    }

    fn entry_mut(&mut self, appid: u32) -> Option<&mut Map> {
        self.list_mut().0.iter_mut().find_map(|(_, v)| match v {
            Value::Map(m) if m.get("appid").and_then(Value::as_int).map(|n| n as u32) == Some(appid) => Some(m),
            _ => None,
        })
    }

    /// Back up the file (if it exists), renumber entries 0..n as Steam
    /// expects, and write atomically. Returns the backup path.
    pub fn save(&mut self) -> Result<Option<PathBuf>> {
        let backup = if self.path.exists() { Some(util::backup_file(&self.path)?) } else { None };
        let list = self.list_mut();
        for (i, (k, _)) in list.0.iter_mut().enumerate() {
            *k = i.to_string();
        }
        util::write_atomic(&self.path, &vdf::dump(&self.data))?;
        Ok(backup)
    }

    /// Add a shortcut for `exe`, or update the one that already runs it
    /// (launch options, overlay off, icon if it has none). Returns the appid
    /// and whether it was newly added. Call [`save`](Self::save) afterwards.
    pub fn upsert(&mut self, name: &str, exe: &Path, icon: Option<&Path>, launch: &str) -> (u32, bool) {
        let target = util::resolve(exe);
        let existing = self
            .entries()
            .into_iter()
            .find(|s| util::resolve(&s.exe) == target)
            .map(|s| s.appid);
        if let Some(appid) = existing {
            let e = self.entry_mut(appid).expect("just found");
            e.set("LaunchOptions", launch);
            e.set("AllowOverlay", 0);
            if let Some(icon) = icon
                && e.str("icon").is_empty() {
                    e.set("icon", icon.to_string_lossy().into_owned());
                }
            return (appid, false);
        }

        let quoted = format!("\"{}\"", exe.display());
        let taken: Vec<u32> = self.entries().iter().map(|s| s.appid).collect();
        let mut appid = shortcut_appid(&quoted, name);
        while taken.contains(&appid) {
            appid = appid.wrapping_add(1) | 0x8000_0000;
        }
        let start_dir = format!("{}/", exe.parent().unwrap_or(Path::new("/")).display());
        // same fields, order and spelling as the shortcuts Steam itself writes
        let entry = Map(vec![
            ("appid".into(), Value::Int(appid as i32)),
            ("appname".into(), name.into()),
            ("Exe".into(), quoted.into()),
            ("StartDir".into(), start_dir.into()),
            ("icon".into(), icon.map(|p| p.to_string_lossy().into_owned()).unwrap_or_default().into()),
            ("ShortcutPath".into(), "".into()),
            ("LaunchOptions".into(), launch.into()),
            ("IsHidden".into(), Value::Int(0)),
            ("AllowDesktopConfig".into(), Value::Int(1)),
            ("AllowOverlay".into(), Value::Int(0)),
            ("OpenVR".into(), Value::Int(0)),
            ("Devkit".into(), Value::Int(0)),
            ("DevkitGameID".into(), "".into()),
            ("DevkitOverrideAppID".into(), Value::Int(0)),
            ("LastPlayTime".into(), Value::Int(0)),
            ("FlatpakAppID".into(), "".into()),
            ("sortas".into(), "".into()),
            ("tags".into(), Value::Map(Map::default())),
        ]);
        let n = self.list().0.len();
        self.list_mut().0.push((n.to_string(), Value::Map(entry)));
        (appid, true)
    }

    /// Set one field of one shortcut. Returns false if the appid isn't here.
    pub fn set_field(&mut self, appid: u32, key: &str, value: impl Into<Value>) -> bool {
        match self.entry_mut(appid) {
            Some(e) => {
                e.set(key, value);
                true
            }
            None => false,
        }
    }

    /// Remove shortcuts by appid; returns how many went.
    pub fn remove(&mut self, appids: &[u32]) -> usize {
        let list = self.list_mut();
        let before = list.0.len();
        list.0.retain(|(_, v)| {
            let id = v.as_map().and_then(|m| m.get("appid")).and_then(Value::as_int).map(|n| n as u32);
            !id.is_some_and(|id| appids.contains(&id))
        });
        before - list.0.len()
    }
}

/// Every `shortcuts.vdf` of every user in every Steam install.
pub fn all_shortcut_files(env: &Env) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for root in &env.steam_roots {
        let Ok(users) = fs::read_dir(root.join("userdata")) else { continue };
        for u in users.flatten() {
            let p = shortcuts_path(&u.path());
            if p.is_file() {
                let p = util::resolve(&p);
                if !out.contains(&p) {
                    out.push(p);
                }
            }
        }
    }
    out
}

pub fn is_running() -> bool {
    Command::new("pgrep").args(["-x", "steam"]).output().map(|o| o.status.success()).unwrap_or(false)
}

/// Ask Steam to quit and wait up to 90 s for it to be gone.
pub fn shutdown() -> Result<()> {
    let _ = Command::new("steam").arg("-shutdown").output();
    for _ in 0..90 {
        if !is_running() {
            // give it a moment to finish writing its files
            std::thread::sleep(Duration::from_secs(2));
            return Ok(());
        }
        std::thread::sleep(Duration::from_secs(1));
    }
    bail!("Steam didn't close within 90 s; quit it manually and try again")
}

pub fn start() -> Result<()> {
    util::spawn_detached(&mut Command::new("steam"))
}

/// Wait until a `steam` process shows up; false if it hasn't within `limit`.
pub fn wait_running(limit: Duration) -> bool {
    let until = std::time::Instant::now() + limit;
    while std::time::Instant::now() < until {
        if is_running() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    is_running()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launch_log() {
        let log = concat!(
            "[2026-01-01 10:00:00] SSGL: UI mode (0->7)\n",
            "[2026-01-02 10:00:00] AppID 16568404293648908288 adding PID 1 as a tracked process \"/s/ubuntu12_32/steam-launch-wrapper -- ",
            "/s/ubuntu12_32/reaper SteamLaunch AppId=3857632236 -- '/mnt/steam/steamapps/common/SteamLinuxRuntime_sniper'/_v2-entry-point ",
            "--verb=waitforexitandrun -- '/s/compatibilitytools.d/GE-Proton10-34'/proton waitforexitandrun  \"/home/u/Tools/Editor/Editor.exe\"\"\n",
            "[2026-01-03 10:00:00] AppID 1 adding PID 2 as a tracked process \"unshare -r -n  /s/steam-launch-wrapper -- /s/reaper SteamLaunch ",
            "AppId=3081112389 -- \"/opt/games/HarborWatch/build/Harbor Watch.exe\"\"\n",
            "[2026-01-04 10:00:00] AppID 3 adding PID 4 as a tracked process \"PROTON_LOG=1 /s/reaper SteamLaunch AppId=3410991460 -- ",
            "'/opt/games/Lanterns/Lanterns.sh' --fullscreen\"\n",
            "[2026-01-05 10:00:00] AppID 3 adding PID 5 as a tracked process \"/s/reaper SteamLaunch AppId=3410991460 -- /opt/games/Lanterns/Lanterns2.sh\"\n",
        );
        let mut m = std::collections::BTreeMap::new();
        parse_launch_log(log, &mut m);
        assert_eq!(m[&3857632236], LaunchRecord { exe: "/home/u/Tools/Editor/Editor.exe".into(), date: "2026-01-02".into() });
        assert_eq!(m[&3081112389].exe, Path::new("/opt/games/HarborWatch/build/Harbor Watch.exe"));
        assert_eq!(m[&3410991460], LaunchRecord { exe: "/opt/games/Lanterns/Lanterns2.sh".into(), date: "2026-01-05".into() }, "latest wins");
        assert_eq!(m.len(), 3);
        assert!(LaunchRecord::describe(None).contains("unknown"));
        assert!(LaunchRecord::describe(m.get(&3857632236)).ends_with("no longer exists"));
    }

    #[test]
    fn appid_matches_steam() {
        // Steam's formula, crc32(exe + name) | 0x80000000, computed independently in Python
        assert_eq!(shortcut_appid("\"/opt/games/Lanterns/Lanterns.sh\"", "Lanterns"), 3410991460);
        assert!(is_shortcut_appid(3410991460));
        assert!(!is_shortcut_appid(1234567));
        assert_eq!(rungameid(3410991460), (3410991460u64 << 32) | 0x0200_0000);
    }

    #[test]
    fn classify_launch_options() {
        let s = Path::new("/home/u/.local/share/gamma/sandbox-game.sh");
        assert_eq!(Sandbox::classify("/home/u/.local/share/gamma/sandbox-game.sh %command%", s), Sandbox::Full);
        assert_eq!(Sandbox::classify("'/home/u/.local/share/gamma/sandbox-game.sh' %command%", s), Sandbox::Full);
        assert_eq!(Sandbox::classify("unshare -r -n %command%", s), Sandbox::NetworkOnly);
        assert_eq!(Sandbox::classify("unshare -rn %command%", s), Sandbox::NetworkOnly);
        assert_eq!(Sandbox::classify("", s), Sandbox::None);
        assert_eq!(Sandbox::classify("PROTON_LOG=1 %command%", s), Sandbox::None);
    }

    #[test]
    fn tool_name() {
        let t = "\"compatibilitytools\"\n{\n  \"compat_tools\"\n  {\n    \"GE-Proton10-34\" // Internal name\n    {\n";
        assert_eq!(tool_internal_name(t).unwrap(), "GE-Proton10-34");
    }

    #[test]
    fn upsert_add_update_remove() {
        let tmp = tempfile::tempdir().unwrap();
        let vdf = tmp.path().join("u/config/shortcuts.vdf");
        let exe = tmp.path().join("Game/Game.exe");
        fs::create_dir_all(exe.parent().unwrap()).unwrap();
        fs::write(&exe, "").unwrap();

        let mut f = ShortcutsFile::load(&vdf).unwrap();
        let (id, added) = f.upsert("Game", &exe, None, "sb %command%");
        assert!(added);
        assert_eq!(f.save().unwrap(), None);

        let mut f = ShortcutsFile::load(&vdf).unwrap();
        let (id2, added) = f.upsert("Game renamed", &exe, Some(Path::new("/i.png")), "sb2 %command%");
        assert!(!added);
        assert_eq!(id, id2);
        let e = &f.entries()[0];
        assert_eq!(e.launch_options, "sb2 %command%");
        assert_eq!(e.icon, "/i.png");
        assert_eq!(e.exe, exe);
        assert!(f.save().unwrap().is_some(), "existing file gets a backup");

        let mut f = ShortcutsFile::load(&vdf).unwrap();
        assert_eq!(f.remove(&[id]), 1);
        f.save().unwrap();
        assert!(ShortcutsFile::load(&vdf).unwrap().entries().is_empty());
    }

    #[test]
    fn grid_art_matching() {
        let tmp = tempfile::tempdir().unwrap();
        let grid = grid_dir(tmp.path());
        fs::create_dir_all(&grid).unwrap();
        for n in ["123.png", "123p.png", "123_hero.png", "1234.png", "99.png"] {
            fs::write(grid.join(n), "").unwrap();
        }
        let names: Vec<_> = grid_art(tmp.path(), 123).iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect();
        assert_eq!(names, ["123.png", "123_hero.png", "123p.png"]);
        assert_eq!(grid_file_appid("123_hero.png"), Some(123));
    }
}
