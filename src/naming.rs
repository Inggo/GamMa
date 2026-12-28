//! Names and folders derived from an executable path.
//!
//! [`game_root`] and [`save_name`] must agree with `sandbox-game.sh`, which
//! computes them independently at launch time: if they drift, GamMa shows (and
//! backs up, and deletes) a save folder the sandbox never uses.

use std::path::{Path, PathBuf};

/// The library `exe` is inside, if any: the deepest one when libraries are
/// nested. `libraries` must be resolved ([`Env::library_roots`]).
///
/// [`Env::library_roots`]: crate::env::Env::library_roots
pub fn library_of<'a>(exe: &Path, libraries: &'a [PathBuf]) -> Option<&'a Path> {
    libraries
        .iter()
        .filter(|l| exe.strip_prefix(l).is_ok_and(|rel| rel.components().count() > 1))
        .max_by_key(|l| l.components().count())
        .map(PathBuf::as_path)
}

/// The game's folder: the top-level folder under a game library if the exe
/// is inside one (deeper than directly in it), else the exe's own folder.
/// Inside the sandbox this whole folder is writable.
pub fn game_root(exe: &Path, libraries: &[PathBuf]) -> PathBuf {
    if let Some(lib) = library_of(exe, libraries)
        && let Some(first) = exe.strip_prefix(lib).ok().and_then(|rel| rel.components().next())
    {
        return lib.join(first.as_os_str());
    }
    exe.parent().map(Path::to_path_buf).unwrap_or_default()
}

/// `$GAME_NAME` in `sandbox-game.sh`: names `game_saves/<name>` and
/// `game_prefixes/<name>`. Library games use their top-level folder;
/// anything else uses the folder the exe is in.
pub fn save_name(exe: &Path, libraries: &[PathBuf]) -> String {
    game_root(exe, libraries)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// `MapleAcademy` -> `Maple Academy`, `castle-quest_s1` ->
/// `Castle Quest S 1`... a starting point the user is expected to edit.
pub fn display_name_from(folder: &str) -> String {
    // separators to spaces
    let mut s = String::new();
    let mut last_sep = false;
    for c in folder.chars() {
        if c == '-' || c == '_' {
            if !last_sep {
                s.push(' ');
            }
            last_sep = true;
        } else {
            s.push(c);
            last_sep = false;
        }
    }
    // split camelCase and letter->digit boundaries
    let chars: Vec<char> = s.chars().collect();
    let mut split = String::new();
    for (i, &c) in chars.iter().enumerate() {
        if i > 0 {
            let prev = chars[i - 1];
            if (prev.is_lowercase() && c.is_uppercase()) || (prev.is_alphabetic() && c.is_ascii_digit()) {
                split.push(' ');
            }
        }
        split.push(c);
    }
    split
        .split_whitespace()
        .map(|w| {
            // Python's str.isupper(): has cased chars and all of them are upper
            let has_cased = w.chars().any(|c| c.is_uppercase() || c.is_lowercase());
            if has_cased && !w.chars().any(char::is_lowercase) {
                w.to_string()
            } else {
                let mut cs = w.chars();
                match cs.next() {
                    Some(f) => f.to_uppercase().chain(cs).collect(),
                    None => String::new(),
                }
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// File-name-safe id for the menu entry and icon: `Star Harbor` ->
/// `star-harbor`.
pub fn slugify(name: &str) -> String {
    let mut out = String::new();
    let mut dash = false;
    for c in name.to_lowercase().chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            out.push(c);
            dash = false;
        } else if !dash {
            out.push('-');
            dash = true;
        }
    }
    out.trim_matches('-').to_string()
}

/// Menu entries for games in a library end in `.<tag>.desktop` (the
/// settings' tag, default `games`) so they can be told apart at a glance in
/// the applications folder.
pub fn desktop_file_name(slug: &str, exe: &Path, libraries: &[PathBuf], tag: &str) -> String {
    if libraries.iter().any(|l| exe.starts_with(l)) {
        format!("{slug}.{tag}.desktop")
    } else {
        format!("{slug}.desktop")
    }
}

/// Inverse of [`desktop_file_name`]: the slug a menu entry was written with.
/// Any `<slug>.<word>` stem counts, not just the current tag, so entries
/// made under an earlier tag keep their slug (slugs and tags have no dots).
pub fn slug_from_desktop(file: &Path) -> String {
    let name = file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let stem = name.trim_end_matches(".desktop");
    let is_word = |w: &str| !w.is_empty() && w.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
    match stem.split_once('.') {
        Some((slug, tag)) if is_word(slug) && is_word(tag) => slug.to_string(),
        _ => stem.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roots() {
        let libs = [PathBuf::from("/opt/games")];
        let h = &libs[..];
        assert_eq!(
            game_root(Path::new("/opt/games/Quiet Meadow/meadow_v1/meadow.exe"), h),
            Path::new("/opt/games/Quiet Meadow")
        );
        assert_eq!(game_root(Path::new("/opt/games/Lanterns/Lanterns.sh"), h), Path::new("/opt/games/Lanterns"));
        assert_eq!(game_root(Path::new("/mnt/data/games/SUNNY HOURS/SUNNYHOURS.exe"), h), Path::new("/mnt/data/games/SUNNY HOURS"));
        assert_eq!(save_name(Path::new("/opt/games/Quiet Meadow/meadow_v1/meadow.exe"), h), "Quiet Meadow");
        // directly in the library: the library itself, which add refuses
        assert_eq!(game_root(Path::new("/opt/games/loose.exe"), h), Path::new("/opt/games"));
        assert_eq!(game_root(Path::new("/x.exe"), &[]), Path::new("/"));
    }

    #[test]
    fn several_libraries() {
        let libs = vec![PathBuf::from("/opt/games"), PathBuf::from("/mnt/data/games"), PathBuf::from("/mnt/data")];
        assert_eq!(game_root(Path::new("/mnt/data/games/SUNNY HOURS/bin/SUNNYHOURS.exe"), &libs), Path::new("/mnt/data/games/SUNNY HOURS"));
        // nested libraries: the deepest one wins, whatever the order
        let rev: Vec<PathBuf> = libs.iter().rev().cloned().collect();
        assert_eq!(game_root(Path::new("/mnt/data/games/SUNNY HOURS/bin/SUNNYHOURS.exe"), &rev), Path::new("/mnt/data/games/SUNNY HOURS"));
        assert_eq!(game_root(Path::new("/mnt/data/Other/deep/x.sh"), &libs), Path::new("/mnt/data/Other"));
        // an exe loose in the inner library falls to the outer one: the root is the
        // inner library itself, which add refuses
        assert_eq!(game_root(Path::new("/mnt/data/games/x.sh"), &libs), Path::new("/mnt/data/games"));
    }

    #[test]
    fn display_names() {
        assert_eq!(display_name_from("MapleAcademy"), "Maple Academy");
        assert_eq!(display_name_from("river-town-friends"), "River Town Friends");
        // a letter->digit boundary gets a space too
        assert_eq!(display_name_from("CastleRPG-S1-2"), "Castle RPG S 1 2");
        assert_eq!(display_name_from("SkyPop"), "Sky Pop");
    }

    #[test]
    fn slugs() {
        assert_eq!(slugify("Star Harbor"), "star-harbor");
        assert_eq!(slugify("Moss, Rust & Old Radios!"), "moss-rust-old-radios");
        assert_eq!(slug_from_desktop(Path::new("/x/lanterns.games.desktop")), "lanterns");
        assert_eq!(slug_from_desktop(Path::new("/x/lanterns.my-tag2.desktop")), "lanterns");
        assert_eq!(slug_from_desktop(Path::new("/x/quarry-hill-college.desktop")), "quarry-hill-college");
        // other apps' reverse-DNS names stay whole
        assert_eq!(slug_from_desktop(Path::new("/x/org.kde.konsole.desktop")), "org.kde.konsole");
    }
}
