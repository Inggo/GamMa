//! The sandbox launcher, `scripts/sandbox-game.sh`, compiled into the binary.
//!
//! Menu entries and Steam shortcuts run games through it by absolute path,
//! so it has to exist on disk even when GamMa isn't running. [`install`]
//! writes the embedded copy to [`Env::sandbox_script`]
//! (`~/.local/share/gamma/sandbox-game.sh`) whenever the file on disk is
//! missing or different. With `GAMMA_SANDBOX_SCRIPT` set, the user manages
//! the script and GamMa never writes it.

use anyhow::{Context, Result};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

use crate::env::Env;

/// `scripts/sandbox-game.sh` as of this build.
pub const SCRIPT: &str = include_str!("../scripts/sandbox-game.sh");

/// Make sure the sandbox script on disk is this build's copy. Returns the
/// path when it had to be written, `None` when it was already current or is
/// managed by the user.
pub fn install(env: &Env) -> Result<Option<PathBuf>> {
    let path = &env.sandbox_script;
    if !env.manage_sandbox_script {
        return Ok(None);
    }
    let current = fs::read(path).ok();
    let mode_ok = fs::metadata(path).is_ok_and(|m| m.permissions().mode() & 0o777 == 0o755);
    if current.as_deref() == Some(SCRIPT.as_bytes()) && mode_ok {
        return Ok(None);
    }
    // executable before it's renamed into place, so a launch never sees it half done
    let dir = path.parent().context("sandbox script path has no parent dir")?;
    fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let tmp = path.with_extension("sh.tmp");
    fs::write(&tmp, SCRIPT).with_context(|| format!("write {}", tmp.display()))?;
    fs::set_permissions(&tmp, fs::Permissions::from_mode(0o755)).with_context(|| format!("chmod {}", tmp.display()))?;
    fs::rename(&tmp, path).with_context(|| format!("replace {}", path.display()))?;
    Ok(Some(path.clone()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util;

    #[test]
    fn installs_once_then_keeps() {
        let tmp = tempfile::tempdir().unwrap();
        let env = Env::new(&tmp.path().join("home"), &tmp.path().join("games"));
        assert!(env.sandbox_script.ends_with(".local/share/gamma/sandbox-game.sh"));
        assert_eq!(install(&env).unwrap().as_deref(), Some(env.sandbox_script.as_path()));
        assert_eq!(fs::read_to_string(&env.sandbox_script).unwrap(), SCRIPT);
        assert!(util::is_executable(&env.sandbox_script));
        assert_eq!(install(&env).unwrap(), None, "already current");
        fs::write(&env.sandbox_script, "#!/bin/sh\n").unwrap();
        assert!(install(&env).unwrap().is_some(), "a changed copy is replaced");
        assert_eq!(fs::read_to_string(&env.sandbox_script).unwrap(), SCRIPT);
    }

    #[test]
    fn user_managed_script_is_left_alone() {
        let tmp = tempfile::tempdir().unwrap();
        let mut env = Env::new(&tmp.path().join("home"), &tmp.path().join("games"));
        env.sandbox_script = tmp.path().join("mine.sh");
        env.manage_sandbox_script = false;
        assert_eq!(install(&env).unwrap(), None);
        assert!(!env.sandbox_script.exists());
    }

    #[test]
    fn embedded_script_has_the_library_rule() {
        // the block wiki/Sandbox-Contract.md tells you to test by hand
        assert!(SCRIPT.starts_with("#!/bin/bash\n"));
        assert!(SCRIPT.contains("GAMMA_SETTINGS=") && SCRIPT.contains("GAME_ROOT=\"$LIBRARY/$GAME_NAME\""));
    }
}
