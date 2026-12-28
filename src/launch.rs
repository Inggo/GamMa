//! Starting things: games, sandboxed directly or through Steam.

use anyhow::{Result, bail};
use std::path::Path;
use std::process::Command;

use crate::env::Env;
use crate::sandbox;
use crate::steam;
use crate::util;

/// Run `exe` through `sandbox-game.sh`, the way the menu entry does. With
/// `debug`, the sandbox writes a full trace (and Proton's log) to the save dir.
pub fn sandboxed(env: &Env, exe: &Path, debug: bool) -> Result<()> {
    sandbox::install(env)?;
    if !env.sandbox_script.is_file() {
        bail!("sandbox script not found: {}", env.sandbox_script.display());
    }
    let mut cmd = Command::new(&env.sandbox_script);
    cmd.arg(exe).current_dir(exe.parent().unwrap_or(Path::new("/")));
    if debug {
        cmd.env("SANDBOX_DEBUG", "1");
    }
    util::spawn_detached(&mut cmd)
}

/// Run a Steam shortcut (Steam applies its launch options and Proton).
pub fn via_steam(appid: u32) -> Result<()> {
    util::spawn_detached(Command::new("steam").arg(format!("steam://rungameid/{}", steam::rungameid(appid))))
}
