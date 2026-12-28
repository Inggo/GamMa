//! Save backups: one `.tar.gz` per backup under
//! `~/.local/share/gamma/backups/<game>/`.
//!
//! A backup holds whatever of these exists:
//! - `game_saves/<game>` (the sandbox's `$HOME` stand-in: Ren'Py and most
//!   native games save here)
//! - the user folder of the Wine prefix (`drive_c/users`)
//! - `pfx/drive_c/users/steamuser` of each Proton prefix
//!
//! Games that save into their own install folder (some Unity games) are
//! not covered; that folder is the game itself.
//!
//! Paths are stored relative to `/`, so restoring extracts over the same
//! places. Before extracting, every member is checked to be under one of the
//! game's own save locations, so a tampered or mismatched archive can't
//! write anywhere else.

use anyhow::{Context, Result, bail};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::env::Env;
use crate::library::Game;
use crate::util;

/// Every save location of the game (existing or not).
pub fn locations(env: &Env, game: &Game) -> Vec<PathBuf> {
    let mut v = vec![game.save_dir(env), env.prefixes_dir.join(&game.save_name).join("drive_c/users")];
    for s in &game.steam {
        if let Some(c) = &s.compatdata {
            v.push(c.join("pfx/drive_c/users/steamuser"));
        }
    }
    v
}

fn backup_dir(env: &Env, game: &Game) -> PathBuf {
    env.backups_dir.join(&game.save_name)
}

#[derive(Debug, Clone)]
pub struct Backup {
    pub path: PathBuf,
    pub size: u64,
}

impl Backup {
    pub fn label(&self) -> String {
        let stem = self.path.file_name().unwrap_or_default().to_string_lossy();
        format!("{} ({})", stem.trim_end_matches(".tar.gz"), util::human_size(self.size))
    }
}

impl std::fmt::Display for Backup {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.label())
    }
}

impl PartialEq for Backup {
    fn eq(&self, other: &Self) -> bool {
        self.path == other.path
    }
}

/// Backups of this game, newest first.
pub fn list(env: &Env, game: &Game) -> Vec<Backup> {
    let Ok(rd) = fs::read_dir(backup_dir(env, game)) else { return vec![] };
    let mut v: Vec<Backup> = rd
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().ends_with(".tar.gz"))
        .map(|e| Backup { size: e.metadata().map(|m| m.len()).unwrap_or(0), path: e.path() })
        .collect();
    v.sort_by(|a, b| b.path.cmp(&a.path));
    v
}

pub fn create(env: &Env, game: &Game) -> Result<PathBuf> {
    let existing: Vec<PathBuf> = locations(env, game).into_iter().filter(|p| p.exists()).collect();
    if existing.is_empty() {
        bail!("{} has no saves yet", game.name);
    }
    let dir = backup_dir(env, game);
    fs::create_dir_all(&dir)?;
    let dest = dir.join(format!("{}.tar.gz", util::timestamp()));
    let mut cmd = Command::new("tar");
    cmd.arg("-czf").arg(&dest).arg("-C").arg("/");
    for p in &existing {
        cmd.arg(p.strip_prefix("/").unwrap_or(p));
    }
    let out = cmd.output().context("run tar")?;
    if !out.status.success() {
        let _ = fs::remove_file(&dest);
        bail!("tar failed: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(dest)
}

/// Extract a backup over the current saves (files not in the backup stay).
pub fn restore(env: &Env, game: &Game, backup: &Path) -> Result<()> {
    let allowed: Vec<PathBuf> =
        locations(env, game).iter().map(|p| p.strip_prefix("/").unwrap_or(p).to_path_buf()).collect();
    let out = Command::new("tar").arg("-tzf").arg(backup).output().context("run tar")?;
    if !out.status.success() {
        bail!("can't read {}: {}", backup.display(), String::from_utf8_lossy(&out.stderr).trim());
    }
    for member in String::from_utf8_lossy(&out.stdout).lines() {
        let m = Path::new(member);
        let bad = m.is_absolute() || m.components().any(|c| matches!(c, std::path::Component::ParentDir));
        if bad || !allowed.iter().any(|a| m.starts_with(a)) {
            bail!("refusing to restore: {member} isn't one of {}'s save locations", game.name);
        }
    }
    let out = Command::new("tar").arg("-xzf").arg(backup).arg("-C").arg("/").output().context("run tar")?;
    if !out.status.success() {
        bail!("tar failed: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(())
}

/// Empty `game_saves/<game>` (the folder itself stays).
pub fn wipe(env: &Env, game: &Game) -> Result<usize> {
    let dir = game.save_dir(env);
    let Ok(rd) = fs::read_dir(&dir) else { return Ok(0) };
    let mut n = 0;
    for e in rd.flatten() {
        util::remove_path(&e.path(), env)?;
        n += 1;
    }
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::Game;

    fn game(env: &Env) -> Game {
        Game {
            root: env.libraries[0].join("G"),
            name: "G".into(),
            launchers: vec![],
            steam: vec![],
            save_name: "G".into(),
            steam_default_tool: false,
            network: false,
            details: None,
        }
    }

    #[test]
    fn backup_wipe_restore() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        let env = Env::new(&base.join("home"), &base.join("games"));
        let g = game(&env);
        assert!(create(&env, &g).is_err(), "nothing to back up yet");

        let saves = g.save_dir(&env);
        fs::create_dir_all(saves.join("sub")).unwrap();
        fs::write(saves.join("sub/1.save"), "progress").unwrap();
        let b = create(&env, &g).unwrap();
        assert_eq!(list(&env, &g).len(), 1);

        assert_eq!(wipe(&env, &g).unwrap(), 1);
        assert!(saves.is_dir() && !saves.join("sub").exists());

        restore(&env, &g, &b).unwrap();
        assert_eq!(fs::read_to_string(saves.join("sub/1.save")).unwrap(), "progress");
    }

    #[test]
    fn restore_refuses_foreign_paths() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        let env = Env::new(&base.join("home"), &base.join("games"));
        let g = game(&env);
        let other = base.join("other");
        fs::create_dir_all(&other).unwrap();
        fs::write(other.join("x"), "x").unwrap();
        let evil = base.join("evil.tar.gz");
        let st = Command::new("tar").arg("-czf").arg(&evil).arg("-C").arg("/").arg(other.strip_prefix("/").unwrap()).status().unwrap();
        assert!(st.success());
        assert!(restore(&env, &g, &evil).is_err());
    }
}
