//! Game icons: pulled out of the .exe (or a Ren'Py / RPG Maker icon file),
//! normalised to a <=256 px PNG.
//!
//! The game files are untrusted, and `wrestool`, `icotool` and ImageMagick
//! are C parsers, so each of them runs inside [`util::run_sandboxed`] with
//! nothing writable except a temp dir.

use anyhow::{Result, bail};
use std::fs;
use std::path::{Path, PathBuf};

use crate::env::Env;
use crate::util;

/// Icon files games commonly ship, relative to the game root, best first.
const LOOSE_ICONS: &[&str] = &[
    "game/gui/window_icon.png",
    "game/gui/icon.png",
    "icon.png",
    "www/icon/icon.png",
    "icon/icon.png",
    "game/icon.png",
    "icon.ico",
    "game/icon.ico",
];

/// `name_3_256x256x32.png` (icotool's naming) -> (width, bit depth).
fn png_rank(p: &Path) -> (u32, u32) {
    let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let Some(stem) = name.strip_suffix(".png") else { return (0, 0) };
    let Some(dims) = stem.rsplit('_').next() else { return (0, 0) };
    let parts: Vec<u32> = dims.split('x').filter_map(|n| n.parse().ok()).collect();
    match parts[..] {
        [w, _h, bpp] => (w, bpp),
        _ => (0, 0),
    }
}

fn pngs_in(dir: &Path, prefix: &str) -> Vec<PathBuf> {
    fs::read_dir(dir)
        .map(|rd| {
            rd.flatten()
                .map(|e| e.path())
                .filter(|p| {
                    let n = p.file_name().unwrap_or_default().to_string_lossy();
                    n.ends_with(".png") && n.starts_with(prefix)
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Extract the game's icon into `dest`. Returns false if none was found.
pub fn extract(exe: &Path, root: &Path, dest: &Path) -> Result<bool> {
    let tmp = tempfile::Builder::new().prefix("gamma-icon.").tempdir()?;
    let t = tmp.path();
    let mut src: Option<PathBuf> = None;

    if exe.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe")) {
        let script = r#"wrestool -x -t 14 "$1" -o ./ && for i in ./*.ico; do icotool -x "$i" -o ./; done"#;
        let _ = util::run_sandboxed(&["sh".as_ref(), "-c".as_ref(), script.as_ref(), "sh".as_ref(), exe.as_os_str()], t);
        let mut icos: Vec<PathBuf> = fs::read_dir(t)?
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|e| e == "ico"))
            .collect();
        icos.sort();
        // the first icon group is the main one; fall back to anything found
        let mut pngs = icos
            .first()
            .map(|i| pngs_in(t, &i.file_stem().unwrap_or_default().to_string_lossy()))
            .unwrap_or_default();
        if pngs.is_empty() {
            pngs = pngs_in(t, "");
        }
        src = pngs.into_iter().max_by_key(|p| png_rank(p));
    }
    if src.is_none() {
        src = LOOSE_ICONS.iter().map(|rel| root.join(rel)).find(|p| p.is_file());
    }
    let Some(src) = src else { return Ok(false) };

    let src = if src.extension().is_some_and(|e| e.eq_ignore_ascii_case("ico")) {
        fs::copy(&src, t.join("in.ico"))?;
        let _ = util::run_sandboxed(&["icotool", "-x", "in.ico", "-o", "./"], t);
        match pngs_in(t, "in_").into_iter().max_by_key(|p| png_rank(p)) {
            Some(p) => p,
            None => return Ok(false),
        }
    } else {
        src
    };
    convert(&src, dest).map(|_| true)
}

/// Turn any image file into a <=256 px PNG at `dest` (ImageMagick, sandboxed).
pub fn convert(src: &Path, dest: &Path) -> Result<()> {
    let tmp = tempfile::Builder::new().prefix("gamma-icon.").tempdir()?;
    let t = tmp.path();
    let ext = src.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_else(|| "png".into());
    let input = format!("in.{ext}");
    fs::copy(src, t.join(&input))?;
    let out = util::run_sandboxed(&["magick", &format!("{input}[0]"), "-resize", "256x256>", "icon.png"], t)?;
    if !out.status.success() || !t.join("icon.png").is_file() {
        bail!("ImageMagick couldn't convert {}: {}", src.display(), String::from_utf8_lossy(&out.stderr).trim());
    }
    fs::create_dir_all(dest.parent().unwrap_or(Path::new("/")))?;
    fs::copy(t.join("icon.png"), dest)?;
    Ok(())
}

fn displayable(p: &Path) -> bool {
    p.is_file() && p.extension().is_some_and(|e| e.eq_ignore_ascii_case("png") || e.eq_ignore_ascii_case("svg"))
}

/// A displayable PNG or SVG for an `Icon=` value or Steam icon path:
/// absolute paths as they are; theme names looked up in hicolor, pixmaps,
/// and any icon theme in the user's icon dir (icon-theme tools install
/// their own themes there, often as SVG). PNG wins over SVG for the same name.
pub fn resolve(env: &Env, icon: &str) -> Option<PathBuf> {
    if icon.is_empty() {
        return None;
    }
    let p = Path::new(icon);
    if p.is_absolute() {
        return displayable(p).then(|| p.to_path_buf());
    }
    let mut dirs = vec![env.icons_dir.clone(), env.game_icons_dir.clone(), env.home.join(".icons")];
    for theme in [env.icons_dir.join("hicolor"), PathBuf::from("/usr/share/icons/hicolor")] {
        for size in ["256x256", "128x128", "512x512", "96x96", "64x64", "48x48", "scalable"] {
            dirs.push(theme.join(size).join("apps"));
        }
    }
    dirs.push(PathBuf::from("/usr/share/pixmaps"));
    for ext in ["png", "svg"] {
        if let Some(found) = dirs.iter().map(|d| d.join(format!("{icon}.{ext}"))).find(|p| p.is_file()) {
            return Some(found);
        }
    }
    find_in_tree(&env.icons_dir, icon, 4)
}

/// `<root>/**/<name>.png|svg`, at most `depth` levels down, PNG first.
fn find_in_tree(root: &Path, name: &str, depth: usize) -> Option<PathBuf> {
    let mut svg = None;
    let mut stack = vec![(root.to_path_buf(), 0)];
    while let Some((dir, d)) = stack.pop() {
        let Ok(rd) = fs::read_dir(&dir) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                if d < depth {
                    stack.push((p, d + 1));
                }
            } else if p.file_stem().is_some_and(|s| s == name) && displayable(&p) {
                if p.extension().is_some_and(|e| e.eq_ignore_ascii_case("png")) {
                    return Some(p);
                }
                svg.get_or_insert(p);
            }
        }
    }
    svg
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranks_icotool_names() {
        assert_eq!(png_rank(Path::new("x_1_256x256x32.png")), (256, 32));
        assert_eq!(png_rank(Path::new("icon.png")), (0, 0));
        let mut v = [PathBuf::from("a_1_16x16x32.png"), PathBuf::from("a_2_256x256x8.png"), PathBuf::from("a_3_256x256x32.png")];
        v.sort_by_key(|p| png_rank(p));
        assert_eq!(v.last().unwrap(), Path::new("a_3_256x256x32.png"));
    }

    #[test]
    fn resolves_theme_icons_anywhere_in_user_dir() {
        let tmp = tempfile::tempdir().unwrap();
        let env = Env::new(&tmp.path().join("home"), &tmp.path().join("H"));
        let svg = env.icons_dir.join("Custom-Theme/apps/scalable/quarry.svg");
        fs::create_dir_all(svg.parent().unwrap()).unwrap();
        fs::write(&svg, "<svg/>").unwrap();
        assert_eq!(resolve(&env, "quarry"), Some(svg));
        assert_eq!(resolve(&env, "missing"), None);
        assert_eq!(resolve(&env, "/nope.png"), None);
    }
}
