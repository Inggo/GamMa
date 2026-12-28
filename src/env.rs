//! Every path GamMa reads or writes, in one struct.
//!
//! Nothing below this module hard-codes `$HOME` or `/opt/games`: it all
//! goes through an [`Env`], so tests can point the whole crate at a temp dir.

use std::path::{Path, PathBuf};

use crate::settings::{self, Settings};

#[derive(Debug, Clone)]
pub struct Env {
    pub home: PathBuf,
    /// The launcher every menu entry and Steam shortcut runs the game through
    /// (`~/.local/share/gamma/sandbox-game.sh`). It stays a separate bash
    /// script on purpose: Steam shortcuts reference it by absolute path in
    /// their launch options. GamMa installs it from `scripts/sandbox-game.sh`
    /// ([`crate::sandbox::install`]).
    pub sandbox_script: PathBuf,
    /// Whether GamMa writes [`Env::sandbox_script`] itself. Off when
    /// `GAMMA_SANDBOX_SCRIPT` points at a script the user maintains.
    pub manage_sandbox_script: bool,
    pub apps_dir: PathBuf,
    /// `~/.local/share/icons`: icons inside it may be deleted with a game.
    pub icons_dir: PathBuf,
    /// `~/.local/share/icons/<tag>`: where GamMa writes game icons.
    pub game_icons_dir: PathBuf,
    /// `~/.local/share/game_saves/<game>`: `$HOME` stand-ins made by the sandbox.
    pub saves_dir: PathBuf,
    /// `~/.local/share/game_prefixes/<game>`: Wine prefixes for menu launches.
    pub prefixes_dir: PathBuf,
    /// `~/.local/share/gamma/backups/<game>/<timestamp>.tar.gz`.
    pub backups_dir: PathBuf,
    /// Game libraries from the settings file (default `/opt/games`).
    /// Games inside one use their top-level folder there as the game root
    /// (the same rule `sandbox-game.sh` applies).
    pub libraries: Vec<PathBuf>,
    /// The settings' tag (default `games`): menu entries for library games
    /// are `<slug>.<tag>.desktop`, and it names [`Env::game_icons_dir`].
    pub tag: String,
    /// SteamGridDB API key from the settings file, for the artwork picker.
    /// Never taken from the environment.
    pub steamgriddb_key: Option<String>,
    /// Launchers the Add dialog starts with ticked.
    pub add_launchers: settings::AddLaunchers,
    /// `~/.config/gamma/settings.conf`.
    pub settings_file: PathBuf,
    /// Problems with the settings file: unreadable (the defaults are in
    /// use) or lines that were skipped.
    pub settings_error: Option<String>,
    /// Candidate Steam installs, first one with `config/config.vdf` wins.
    pub steam_roots: Vec<PathBuf>,
    /// Refuse to write Steam's files while the client runs. Only tests turn
    /// this off (their Steam install is a temp dir the real client never sees).
    pub guard_steam: bool,
}

impl Env {
    /// The real machine: `$HOME`, the settings file, plus a
    /// `GAMMA_SANDBOX_SCRIPT` override for the sandbox script.
    pub fn detect() -> Self {
        let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/"));
        let mut env = Self::new(&home, Path::new(settings::DEFAULT_LIBRARY));
        env.settings_file = settings::default_path(&home);
        match Settings::load(&env.settings_file) {
            Ok((s, warnings)) => {
                env.set_settings(&s);
                env.settings_error = (!warnings.is_empty()).then(|| warnings.join("; "));
            }
            Err(e) => env.settings_error = Some(format!("{e:#} (using {})", settings::DEFAULT_LIBRARY)),
        }
        if let Some(p) = std::env::var_os("GAMMA_SANDBOX_SCRIPT") {
            env.sandbox_script = PathBuf::from(p);
            env.manage_sandbox_script = false;
        }
        env
    }

    /// Everything derived from a home directory and one library dir.
    /// Tests pass a temp dir for both so nothing real is touched.
    pub fn new(home: &Path, library: &Path) -> Self {
        let share = home.join(".local/share");
        Env {
            home: home.to_path_buf(),
            sandbox_script: share.join("gamma/sandbox-game.sh"),
            manage_sandbox_script: true,
            apps_dir: share.join("applications"),
            icons_dir: share.join("icons"),
            game_icons_dir: share.join("icons").join(settings::DEFAULT_TAG),
            saves_dir: share.join("game_saves"),
            prefixes_dir: share.join("game_prefixes"),
            backups_dir: share.join("gamma/backups"),
            libraries: vec![library.to_path_buf()],
            tag: settings::DEFAULT_TAG.to_string(),
            steamgriddb_key: None,
            add_launchers: settings::AddLaunchers::default(),
            settings_file: home.join(".config/gamma/settings.conf"),
            settings_error: None,
            steam_roots: vec![
                home.join(".steam/debian-installation"),
                home.join(".local/share/Steam"),
                home.join(".var/app/com.valvesoftware.Steam/.local/share/Steam"),
            ],
            guard_steam: true,
        }
    }

    /// The libraries with symlinks resolved ([`Settings::library_roots`]).
    pub fn library_roots(&self) -> Vec<PathBuf> {
        settings::library_roots(&self.libraries)
    }

    /// Apply new settings to this Env (after the file was saved).
    pub fn set_settings(&mut self, s: &Settings) {
        self.libraries = s.libraries.clone();
        self.tag = s.tag.clone();
        self.game_icons_dir = self.icons_dir.join(&s.tag);
        self.steamgriddb_key = s.steamgriddb_key.clone();
        self.add_launchers = s.add_launchers;
        self.settings_error = None;
    }
}
