//! App-menu entries (`~/.local/share/applications/*.desktop`).
//!
//! `Exec=` is decoded in the two steps the Desktop Entry spec defines: first
//! the string-level escapes of the value (`\\`, `\s`, ...), then the
//! argument quoting (double quotes, with `\"` `` \` `` `\$` `\\` inside).
//! [`quote_arg`] is the exact inverse, which the tests check.

use anyhow::{Context, Result};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::util;

#[derive(Debug, Clone, Default)]
pub struct DesktopFile {
    pub path: PathBuf,
    pub name: String,
    pub exec: String,
    pub workdir: String,
    pub icon: String,
    pub hidden: bool,
}

impl DesktopFile {
    pub fn args(&self) -> Vec<String> {
        split_exec(&self.exec)
    }

    /// Steam writes its own entries (`steam steam://rungameid/...`); those
    /// are Steam store games, not something GamMa manages.
    pub fn is_steam_store_entry(&self) -> bool {
        self.exec.contains("steam://")
    }

    /// True if `Path=` or any `Exec=` argument points into `folder`.
    pub fn points_into(&self, folder: &Path) -> bool {
        (!self.workdir.is_empty() && util::is_inside(Path::new(&self.workdir), folder))
            || self.args().iter().any(|a| a.starts_with('/') && util::is_inside(Path::new(a), folder))
    }
}

/// Parse the `[Desktop Entry]` group of a file (other groups, such as
/// desktop actions, are ignored).
pub fn parse(path: &Path, text: &str) -> DesktopFile {
    let mut d = DesktopFile { path: path.to_path_buf(), ..Default::default() };
    let mut in_main = false;
    for line in text.lines() {
        let line = line.trim_end();
        if line.starts_with('[') {
            in_main = line == "[Desktop Entry]";
            continue;
        }
        if !in_main || line.starts_with('#') {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else { continue };
        let v = v.trim_start();
        match k.trim() {
            "Name" => d.name = unescape_value(v),
            "Exec" => d.exec = unescape_value(v),
            "Path" => d.workdir = unescape_value(v),
            "Icon" => d.icon = unescape_value(v),
            "NoDisplay" | "Hidden" if v == "true" => d.hidden = true,
            _ => {}
        }
    }
    d
}

/// All entries in `dir`, sorted by file name.
pub fn read_all(dir: &Path) -> Vec<DesktopFile> {
    let Ok(rd) = fs::read_dir(dir) else { return vec![] };
    let mut v: Vec<DesktopFile> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "desktop"))
        .filter_map(|p| fs::read_to_string(&p).ok().map(|t| parse(&p, &t)))
        .collect();
    v.sort_by(|a, b| a.path.cmp(&b.path));
    v
}

/// String-level escapes of a desktop-file value.
fn unescape_value(v: &str) -> String {
    let mut out = String::new();
    let mut it = v.chars();
    while let Some(c) = it.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match it.next() {
            Some('s') => out.push(' '),
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some('\\') => out.push('\\'),
            Some(o) => {
                // not a value escape: leave it for the Exec quoting step
                out.push('\\');
                out.push(o);
            }
            None => out.push('\\'),
        }
    }
    out
}

/// Split an (already value-unescaped) `Exec=` into arguments, dropping field
/// codes like `%f` / `%U` and turning `%%` into `%`.
pub fn split_exec(exec: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut cur = String::new();
    let mut have = false;
    let mut quoted = false;
    let mut it = exec.chars().peekable();
    while let Some(c) = it.next() {
        if quoted {
            match c {
                '"' => quoted = false,
                '\\' if matches!(it.peek(), Some('"' | '`' | '$' | '\\')) => cur.push(it.next().unwrap()),
                c => cur.push(c),
            }
        } else {
            match c {
                '"' => {
                    quoted = true;
                    have = true;
                }
                ' ' | '\t' => {
                    if have {
                        args.push(std::mem::take(&mut cur));
                        have = false;
                    }
                }
                c => {
                    cur.push(c);
                    have = true;
                }
            }
        }
    }
    if have {
        args.push(cur);
    }
    args.into_iter()
        .filter_map(|a| {
            if a.len() == 2 && a.starts_with('%') && a != "%%" {
                return None; // field code
            }
            Some(a.replace("%%", "%"))
        })
        .collect()
}

/// Quote one argument for `Exec=` (both spec levels), the inverse of
/// [`split_exec`] after [`unescape_value`].
pub fn quote_arg(arg: &str) -> String {
    let needs = arg.is_empty() || arg.chars().any(|c| " \t\n\"'\\`$<>~|&;*?#()".contains(c));
    let a = arg.replace('%', "%%");
    if !needs {
        return a;
    }
    let mut q = String::from("\"");
    for c in a.chars() {
        if matches!(c, '"' | '`' | '$' | '\\') {
            q.push('\\');
        }
        q.push(c);
    }
    q.push('"');
    // value level: every backslash is written doubled
    q.replace('\\', "\\\\")
}

fn escape_value(v: &str) -> String {
    v.replace('\\', "\\\\").replace('\n', "\\n").replace('\t', "\\t")
}

/// Write a menu entry that launches `exe` through the sandbox script.
pub fn write_game_entry(path: &Path, name: &str, sandbox: &Path, exe: &Path, icon: Option<&Path>) -> Result<()> {
    let workdir = exe.parent().unwrap_or(Path::new("/"));
    let text = [
        "[Desktop Entry]".to_string(),
        "Type=Application".into(),
        "Version=1.0".into(),
        format!("Name={}", escape_value(name)),
        "Comment=Sandboxed game (no network, no home access)".into(),
        "Categories=Game;".into(),
        format!("Exec={}", sandbox_exec(sandbox, exe)),
        format!("Path={}", escape_value(&workdir.to_string_lossy())),
        format!("Icon={}", icon.map(|p| escape_value(&p.to_string_lossy())).unwrap_or_else(|| "applications-games".into())),
        "Terminal=false".into(),
        "StartupNotify=true".into(),
        String::new(),
    ]
    .join("\n");
    fs::create_dir_all(path.parent().context("no parent")?)?;
    util::write_atomic(path, text.as_bytes())?;
    refresh_db(path.parent().unwrap());
    Ok(())
}

pub fn sandbox_exec(sandbox: &Path, exe: &Path) -> String {
    format!("{} {}", quote_arg(&sandbox.to_string_lossy()), quote_arg(&exe.to_string_lossy()))
}

/// Change (or add) one key in the `[Desktop Entry]` group in place, keeping
/// every other line (and KDE's extra keys) as it is. `value` is raw (not yet
/// escaped), except for `Exec`, which must already be quoted.
pub fn set_key(path: &Path, key: &str, value: &str) -> Result<()> {
    let text = fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
    let value = if key == "Exec" { value.to_string() } else { escape_value(value) };
    let mut out = Vec::new();
    let mut in_main = false;
    let mut done = false;
    for line in text.lines() {
        if line.starts_with('[') {
            if in_main && !done {
                out.push(format!("{key}={value}"));
                done = true;
            }
            in_main = line.trim_end() == "[Desktop Entry]";
        } else if in_main && !done && line.split_once('=').is_some_and(|(k, _)| k.trim() == key) {
            out.push(format!("{key}={value}"));
            done = true;
            continue;
        }
        out.push(line.to_string());
    }
    if !done {
        out.push(format!("{key}={value}"));
    }
    util::write_atomic(path, (out.join("\n") + "\n").as_bytes())?;
    refresh_db(path.parent().context("no parent")?);
    Ok(())
}

pub fn refresh_db(dir: &Path) {
    let _ = Command::new("update-desktop-database").arg(dir).output();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exec_roundtrip() {
        for arg in ["/opt/games/Star Harbor/Star-Harbor.exe", "plain", "a\"b", "back\\slash", "50%", "$HOME", "`x`", ""] {
            let line = format!("Exec=/s.sh {}", quote_arg(arg));
            let d = parse(Path::new("/x.desktop"), &format!("[Desktop Entry]\n{line}\n"));
            assert_eq!(d.args(), vec!["/s.sh".to_string(), arg.to_string()], "{line}");
        }
    }

    #[test]
    fn reads_existing_styles() {
        let t = "[Desktop Entry]\nName=Painted Sky\nExec=/home/u/.local/share/gamma/sandbox-game.sh \"/opt/games/PaintedSky/PaintedSky.exe\"\nPath=/opt/games/PaintedSky\n\n[Desktop Action Log]\nExec=/other %f\n";
        let d = parse(Path::new("/a.desktop"), t);
        assert_eq!(d.args(), ["/home/u/.local/share/gamma/sandbox-game.sh", "/opt/games/PaintedSky/PaintedSky.exe"]);
        assert_eq!(d.name, "Painted Sky");
        assert_eq!(split_exec("app %U --x"), ["app", "--x"]);
    }

    #[test]
    fn set_key_keeps_other_lines() {
        let tmp = tempfile::tempdir().unwrap();
        let p = tmp.path().join("g.desktop");
        fs::write(&p, "[Desktop Entry]\nName=Old\nX-KDE-Username=\n\n[Desktop Action A]\nName=Action\n").unwrap();
        set_key(&p, "Name", "New").unwrap();
        set_key(&p, "Icon", "/i.png").unwrap();
        let t = fs::read_to_string(&p).unwrap();
        assert_eq!(t, "[Desktop Entry]\nName=New\nX-KDE-Username=\n\nIcon=/i.png\n[Desktop Action A]\nName=Action\n");
    }

    #[test]
    fn write_and_read_entry() {
        let tmp = tempfile::tempdir().unwrap();
        let p = tmp.path().join("apps/g.games.desktop");
        let exe = Path::new("/opt/games/My Game/Game.exe");
        write_game_entry(&p, "My Game", Path::new("/s/sandbox-game.sh"), exe, None).unwrap();
        let d = parse(&p, &fs::read_to_string(&p).unwrap());
        assert_eq!(d.args(), ["/s/sandbox-game.sh", "/opt/games/My Game/Game.exe"]);
        assert_eq!(d.workdir, "/opt/games/My Game");
        assert!(d.points_into(Path::new("/opt/games/My Game")));
        assert!(!d.points_into(Path::new("/opt/games/My")));
    }
}
