//! `~/.config/gamma/settings.conf`: the folders GamMa scans for games, the
//! tag on GamMa's menu entries and icon folder, the SteamGridDB API key, and
//! which launchers the Add dialog starts with.
//!
//! A plain `key = value` file so `sandbox-game.sh` can read it with a bash
//! regex: both sides need the same library list to agree on game roots (see
//! `wiki/Sandbox-Contract.md`). One `library = <dir>` line per folder, at
//! most one each of `tag = <name>`, `steamgriddb_key = <key>` and
//! `add_launchers = both|steam|menu` (the script ignores them); `#` starts a comment line. A missing file means the default, `/opt/games`.
//! The file holds a secret, so it's saved readable by its owner only.

use anyhow::{Context, Result, bail};
use std::fs;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use crate::util;

pub const DEFAULT_LIBRARY: &str = "/opt/games";
pub const DEFAULT_TAG: &str = "games";

/// A usable tag: one file-name word (`a-z`, `0-9`, `-`), so `<slug>.<tag>.desktop`
/// splits back into slug and tag at the only dot.
pub fn valid_tag(t: &str) -> bool {
    !t.is_empty() && t.len() <= 32 && t.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// Which launchers the Add dialog has ticked when it opens.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AddLaunchers {
    /// App-menu entry and Steam shortcut.
    #[default]
    Both,
    SteamOnly,
    MenuOnly,
}

impl AddLaunchers {
    pub const ALL: [AddLaunchers; 3] = [AddLaunchers::Both, AddLaunchers::SteamOnly, AddLaunchers::MenuOnly];

    /// The value in `settings.conf`.
    pub fn key(self) -> &'static str {
        match self {
            AddLaunchers::Both => "both",
            AddLaunchers::SteamOnly => "steam",
            AddLaunchers::MenuOnly => "menu",
        }
    }

    pub fn from_key(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|a| a.key() == s)
    }

    pub fn menu(self) -> bool {
        self != AddLaunchers::SteamOnly
    }

    pub fn steam(self) -> bool {
        self != AddLaunchers::MenuOnly
    }
}

impl std::fmt::Display for AddLaunchers {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            AddLaunchers::Both => "App menu and Steam",
            AddLaunchers::SteamOnly => "Steam only",
            AddLaunchers::MenuOnly => "App menu only",
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    /// Game libraries: a game directly under one uses its top-level folder
    /// as the game root. Absolute paths, as written in the file.
    pub libraries: Vec<PathBuf>,
    /// Marks what GamMa made for library games: menu entries are
    /// `<slug>.<tag>.desktop`, icons go in `~/.local/share/icons/<tag>`.
    pub tag: String,
    /// SteamGridDB API key for the artwork picker. GamMa never reads
    /// `$STEAMGRIDDB_API_KEY`: this is the only place the key comes from.
    pub steamgriddb_key: Option<String>,
    /// Launchers ticked when the Add dialog opens (the CLI's `gamma add`
    /// ignores this: it makes both unless told `--no-menu`/`--no-steam`).
    pub add_launchers: AddLaunchers,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            libraries: vec![PathBuf::from(DEFAULT_LIBRARY)],
            tag: DEFAULT_TAG.into(),
            steamgriddb_key: None,
            add_launchers: AddLaunchers::default(),
        }
    }
}

/// `$XDG_CONFIG_HOME/gamma/settings.conf`, else `~/.config/gamma/settings.conf`.
/// `sandbox-game.sh` uses the same rule.
pub fn default_path(home: &Path) -> PathBuf {
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| home.join(".config"));
    config.join("gamma/settings.conf")
}

impl Settings {
    /// Missing file: the defaults. Unreadable: an error. Lines that don't
    /// parse are skipped (as `sandbox-game.sh` skips them, so both still
    /// agree) and come back as warnings.
    pub fn load(path: &Path) -> Result<(Settings, Vec<String>)> {
        let text = match fs::read_to_string(path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok((Settings::default(), Vec::new())),
            Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
        };
        let (s, warnings) = Self::parse(&text);
        Ok((s, warnings.into_iter().map(|w| format!("{}: {w} (line ignored)", path.display())).collect()))
    }

    pub fn parse(text: &str) -> (Settings, Vec<String>) {
        let mut libraries = Vec::new();
        let mut tag = DEFAULT_TAG.to_string();
        let mut steamgriddb_key = None;
        let mut add_launchers = AddLaunchers::default();
        let mut warnings = Vec::new();
        for (n, line) in text.lines().enumerate() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                warnings.push(format!("line {}: expected `key = value`", n + 1));
                continue;
            };
            match key.trim() {
                "library" => {
                    let p = PathBuf::from(value.trim());
                    if p.is_absolute() {
                        libraries.push(p);
                    } else {
                        warnings.push(format!("line {}: library must be an absolute path", n + 1));
                    }
                }
                "tag" => {
                    let t = value.trim();
                    if valid_tag(t) {
                        tag = t.to_string();
                    } else {
                        warnings.push(format!("line {}: tag must be lowercase letters, digits and dashes", n + 1));
                    }
                }
                "steamgriddb_key" => {
                    let k = value.trim();
                    steamgriddb_key = (!k.is_empty()).then(|| k.to_string());
                }
                "add_launchers" => match AddLaunchers::from_key(value.trim()) {
                    Some(a) => add_launchers = a,
                    None => warnings.push(format!("line {}: add_launchers must be both, steam or menu", n + 1)),
                },
                other => warnings.push(format!("line {}: unknown setting {other:?}", n + 1)),
            }
        }
        (Settings { libraries, tag, steamgriddb_key, add_launchers }, warnings)
    }

    pub fn to_text(&self) -> String {
        let mut s = String::from(
            "# GamMa settings, written by GamMa's Settings dialog.\n\
             # GamMa's sandbox-game.sh reads the library lines too.\n\
             #\n\
             # library = <folder>: scan it for games. A game anywhere inside uses its\n\
             # top-level folder there as its game folder (writable in the sandbox)\n\
             # and as the name of its save folder.\n\
             #\n\
             # tag = <name>: menu entries GamMa makes for library games are\n\
             # <game>.<name>.desktop and their icons go in ~/.local/share/icons/<name>.\n\
             #\n\
             # steamgriddb_key = <key>: SteamGridDB API key for the artwork picker\n\
             # (steamgriddb.com, Preferences, API). Without it SteamGridDB is skipped.\n\
             #\n\
             # add_launchers = both|steam|menu: what the Add dialog starts with ticked:\n\
             # app-menu entry and Steam shortcut, Steam only, or app menu only.\n",
        );
        for l in &self.libraries {
            s.push_str(&format!("library = {}\n", l.display()));
        }
        s.push_str(&format!("tag = {}\n", self.tag));
        if let Some(k) = &self.steamgriddb_key {
            s.push_str(&format!("steamgriddb_key = {k}\n"));
        }
        s.push_str(&format!("add_launchers = {}\n", self.add_launchers.key()));
        s
    }

    /// The libraries with symlinks resolved, the form every path comparison
    /// needs. `/` is dropped: `sandbox-game.sh` can never match it either.
    pub fn library_roots(&self) -> Vec<PathBuf> {
        library_roots(&self.libraries)
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        self.validate()?;
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        }
        // 0600 from the start (the key is a secret); the rename keeps it
        let tmp = path.with_extension("conf.tmp");
        let _ = fs::remove_file(&tmp);
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)
            .with_context(|| format!("creating {}", tmp.display()))?;
        f.write_all(self.to_text().as_bytes()).with_context(|| format!("writing {}", tmp.display()))?;
        drop(f);
        fs::rename(&tmp, path).with_context(|| format!("replacing {}", path.display()))
    }

    /// Refuse libraries that would make whole drives or `$HOME` a "game
    /// library": every folder under it would become a game.
    pub fn validate(&self) -> Result<()> {
        let home = std::env::var_os("HOME").map(PathBuf::from).map(|h| util::resolve(&h));
        for (i, l) in self.libraries.iter().enumerate() {
            let s = l.to_string_lossy();
            if !l.is_absolute() || s.trim() != s || s.contains('\n') {
                bail!("not a usable absolute path: {s:?}");
            }
            let r = util::resolve(l);
            if r.components().count() < 2 || Some(&r) == home.as_ref() {
                bail!("{} is too broad to be a game library", l.display());
            }
            if self.libraries[..i].iter().any(|o| util::resolve(o) == r) {
                bail!("{} is listed twice", l.display());
            }
        }
        if !valid_tag(&self.tag) {
            bail!("the tag must be lowercase letters, digits and dashes (like {DEFAULT_TAG:?})");
        }
        if let Some(k) = &self.steamgriddb_key
            && (k.is_empty() || k.chars().any(|c| c.is_whitespace() || c.is_control()))
        {
            bail!("the SteamGridDB key can't be empty or contain spaces");
        }
        Ok(())
    }
}

/// [`Settings::library_roots`] for a bare list.
pub fn library_roots(libraries: &[PathBuf]) -> Vec<PathBuf> {
    libraries.iter().map(|l| util::resolve(l)).filter(|l| l.parent().is_some()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_and_roundtrip() {
        let (s, w) = Settings::parse("# c\n\n  library =  /opt/games \nlibrary=/mnt/data/Games With Spaces\n");
        assert_eq!(s.libraries, vec![PathBuf::from("/opt/games"), PathBuf::from("/mnt/data/Games With Spaces")]);
        assert!(w.is_empty());
        assert_eq!(Settings::parse(&s.to_text()), (s, vec![]));
        // bad lines are skipped, the good ones kept
        let (s, w) = Settings::parse("library = relative/path\ncolour = blue\njust words\nlibrary = /ok\nlibrary =\n");
        assert_eq!(s.libraries, vec![PathBuf::from("/ok")]);
        assert_eq!(w.len(), 4, "{w:?}");
    }

    #[test]
    fn tag_default_override_and_bad() {
        assert_eq!(Settings::parse("library = /opt/x\n").0.tag, DEFAULT_TAG);
        let (s, w) = Settings::parse("tag =  my-games2 \n");
        assert!(w.is_empty(), "{w:?}");
        assert_eq!(s.tag, "my-games2");
        assert_eq!(Settings::parse(&s.to_text()), (s.clone(), vec![]));
        for bad in ["tag = My Games", "tag = a.b", "tag = ", "tag = ../x"] {
            let (s, w) = Settings::parse(bad);
            assert_eq!((s.tag.as_str(), w.len()), (DEFAULT_TAG, 1), "{bad}");
        }
        assert!(Settings { tag: "a.b".into(), ..s.clone() }.validate().is_err());
        assert!(Settings { tag: String::new(), ..s }.validate().is_err());
    }

    #[test]
    fn missing_file_is_default_and_save_load() {
        let tmp = tempfile::tempdir().unwrap();
        let p = tmp.path().join("cfg/gamma/settings.conf");
        assert_eq!(Settings::load(&p).unwrap(), (Settings::default(), vec![]));
        let s = Settings { libraries: vec![tmp.path().join("Games"), PathBuf::from("/opt/games")], ..Settings::default() };
        s.save(&p).unwrap();
        assert_eq!(Settings::load(&p).unwrap().0, s);
        // an empty list is a valid choice and must not fall back to the default
        Settings { libraries: vec![], ..Settings::default() }.save(&p).unwrap();
        assert!(Settings::load(&p).unwrap().0.libraries.is_empty());
    }

    #[test]
    fn steamgriddb_key_roundtrip_and_private() {
        use std::os::unix::fs::PermissionsExt;
        let (s, w) = Settings::parse("library = /opt/x\nsteamgriddb_key =  abc123 \n");
        assert!(w.is_empty(), "{w:?}");
        assert_eq!(s.steamgriddb_key.as_deref(), Some("abc123"));
        assert_eq!(Settings::parse(&s.to_text()), (s.clone(), vec![]));
        // blank means no key
        assert_eq!(Settings::parse("steamgriddb_key =\n").0.steamgriddb_key, None);
        assert!(Settings { steamgriddb_key: Some("a b".into()), ..s.clone() }.validate().is_err());

        let tmp = tempfile::tempdir().unwrap();
        let p = tmp.path().join("settings.conf");
        fs::write(&p, "library = /opt/x\n").unwrap();
        fs::set_permissions(&p, fs::Permissions::from_mode(0o644)).unwrap();
        s.save(&p).unwrap();
        assert_eq!(fs::metadata(&p).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(Settings::load(&p).unwrap().0, s);
    }

    #[test]
    fn add_launchers_default_override_and_bad() {
        assert_eq!(Settings::parse("library = /opt/x\n").0.add_launchers, AddLaunchers::Both);
        for a in AddLaunchers::ALL {
            let s = Settings { add_launchers: a, ..Settings::default() };
            assert_eq!(Settings::parse(&s.to_text()), (s, vec![]));
        }
        let (s, w) = Settings::parse("add_launchers =  steam \n");
        assert!(w.is_empty(), "{w:?}");
        assert_eq!((s.add_launchers.menu(), s.add_launchers.steam()), (false, true));
        let (s, w) = Settings::parse("add_launchers = wine\n");
        assert_eq!((s.add_launchers, w.len()), (AddLaunchers::Both, 1));
    }

    #[test]
    fn refuses_broad_or_duplicate() {
        assert!(Settings { libraries: vec!["/".into()], ..Settings::default() }.validate().is_err());
        assert!(Settings { libraries: vec!["/opt/x".into(), "/opt/x".into()], ..Settings::default() }.validate().is_err());
        assert!(Settings { libraries: vec!["/opt/x".into()], ..Settings::default() }.validate().is_ok());
    }
}
