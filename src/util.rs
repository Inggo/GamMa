//! Small filesystem and process helpers shared by every module.

use anyhow::{Context, Result, bail};
use std::ffi::OsStr;
use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Output, Stdio};

use crate::env::Env;

/// Like `Path.resolve(strict=False)` in Python: canonicalise the longest
/// existing ancestor and append the rest lexically. Paths in `.desktop` files
/// and `shortcuts.vdf` may point at games that are gone, and those still have
/// to be matched against a folder.
///
/// Paths on a network mount ([`on_network`]) are only cleaned up lexically:
/// canonicalising them means a round trip to the server, which can take
/// seconds when it's busy.
pub fn resolve(p: &Path) -> PathBuf {
    if on_network(p) {
        let abs = if p.is_absolute() { p.to_path_buf() } else { std::env::current_dir().unwrap_or_default().join(p) };
        return normalize(&abs);
    }
    if let Ok(c) = p.canonicalize() {
        return c;
    }
    let abs = if p.is_absolute() {
        p.to_path_buf()
    } else {
        std::env::current_dir().unwrap_or_default().join(p)
    };
    let mut existing = abs.as_path();
    let mut rest: Vec<&OsStr> = Vec::new();
    loop {
        if let Ok(c) = existing.canonicalize() {
            let mut out = c;
            for part in rest.iter().rev() {
                out.push(part);
            }
            return normalize(&out);
        }
        match (existing.parent(), existing.file_name()) {
            (Some(parent), Some(name)) => {
                rest.push(name);
                existing = parent;
            }
            _ => return normalize(&abs),
        }
    }
}

/// Lexically drop `.` and resolve `..` (only used on the non-existing tail).
fn normalize(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Filesystem types whose files live on another machine.
const NETWORK_FS: &[&str] =
    &["cifs", "smb3", "smbfs", "nfs", "nfs4", "afs", "ceph", "glusterfs", "9p", "davfs", "fuse.sshfs", "fuse.rclone", "fuse.davfs2"];

/// Mount points of network filesystems in a `/proc/self/mounts` text
/// (fields are space-separated, with spaces in paths written as `\040`).
pub fn parse_network_mounts(text: &str) -> Vec<PathBuf> {
    text.lines()
        .filter_map(|l| {
            let mut f = l.split(' ');
            let (_dev, dir, fstype) = (f.next()?, f.next()?, f.next()?);
            NETWORK_FS.contains(&fstype).then(|| PathBuf::from(unescape_mount(dir)))
        })
        .filter(|p| p.parent().is_some())
        .collect()
}

fn unescape_mount(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\\' && i + 3 < b.len() && b[i + 1..i + 4].iter().all(|c| (b'0'..=b'7').contains(c)) {
            out.push((b[i + 1] - b'0') * 64 + (b[i + 2] - b'0') * 8 + (b[i + 3] - b'0'));
            i += 4;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Network mount points on this machine, read once per run (mounts made
/// while GamMa runs are not noticed until it restarts).
pub fn network_mounts() -> &'static [PathBuf] {
    static MOUNTS: std::sync::OnceLock<Vec<PathBuf>> = std::sync::OnceLock::new();
    MOUNTS.get_or_init(|| fs::read_to_string("/proc/self/mounts").map(|t| parse_network_mounts(&t)).unwrap_or_default())
}

/// Whether `p` is on a network mount, judged from the path alone (never
/// touches the file). A local symlink into a network mount isn't detected.
pub fn on_network(p: &Path) -> bool {
    network_mounts().iter().any(|m| p.starts_with(m))
}

/// True if `path` (resolved) is `folder` or somewhere below it. `folder` must
/// already be resolved.
pub fn is_inside(path: &Path, folder: &Path) -> bool {
    if path.as_os_str().is_empty() {
        return false;
    }
    resolve(path).starts_with(folder)
}

/// Steam stores paths quoted (`"/opt/x/Game.exe"`); strip that.
pub fn unquote(s: &str) -> &str {
    s.trim().trim_matches('"')
}

/// The last line of defence before anything is deleted. Refuses `/`, `$HOME`
/// and its direct parents, the library roots, whole drives under `/mnt` and
/// `/media`, and anything with fewer than three path components.
pub fn check_deletable(path: &Path, env: &Env) -> Result<()> {
    let p = resolve(path);
    let protected = [
        PathBuf::from("/"),
        PathBuf::from("/opt"),
        PathBuf::from("/mnt"),
        PathBuf::from("/media"),
        env.home.clone(),
        env.saves_dir.clone(),
        env.prefixes_dir.clone(),
        env.apps_dir.clone(),
        env.icons_dir.clone(),
        env.game_icons_dir.clone(),
        env.backups_dir.clone(),
    ];
    if protected.iter().chain(&env.libraries).any(|x| resolve(x) == p) || env.home.starts_with(&p) {
        bail!("refusing to delete {}", p.display());
    }
    if p.components().count() < 3 {
        bail!("refusing to delete {} (too close to /)", p.display());
    }
    if let Some(parent) = p.parent() {
        let user_media = Path::new("/media").join(std::env::var("USER").unwrap_or_default());
        if parent == Path::new("/mnt") || parent == Path::new("/media") || parent == user_media {
            bail!("refusing to delete {} (a whole drive)", p.display());
        }
    }
    Ok(())
}

/// Delete a file, symlink or directory tree, after [`check_deletable`].
pub fn remove_path(path: &Path, env: &Env) -> Result<()> {
    check_deletable(path, env)?;
    let meta = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e).with_context(|| format!("stat {}", path.display())),
    };
    if meta.is_dir() {
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    }
    .with_context(|| format!("delete {}", path.display()))
}

/// Local time as `YYYYmmdd-HHMMSS`, the suffix of backup files.
pub fn timestamp() -> String {
    Command::new("date")
        .arg("+%Y%m%d-%H%M%S")
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            let secs = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            secs.to_string()
        })
}

/// Copy `path` to `path.bak-<timestamp>` next to itself. Returns the copy.
pub fn backup_file(path: &Path) -> Result<PathBuf> {
    let name = path.file_name().context("no file name")?.to_string_lossy();
    let mut dest = path.with_file_name(format!("{name}.bak-{}", timestamp()));
    // two edits in the same second must not overwrite the first backup
    let mut n = 1;
    while dest.exists() {
        dest = path.with_file_name(format!("{name}.bak-{}-{n}", timestamp()));
        n += 1;
    }
    fs::copy(path, &dest).with_context(|| format!("back up {}", path.display()))?;
    Ok(dest)
}

/// Write via a temp file in the same directory, then rename over the target,
/// so a crash never leaves Steam with a half-written file.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let dir = path.parent().context("no parent dir")?;
    fs::create_dir_all(dir)?;
    let tmp = path.with_extension(format!(
        "{}.tmp",
        path.extension().map(|e| e.to_string_lossy()).unwrap_or_default()
    ));
    fs::write(&tmp, bytes).with_context(|| format!("write {}", tmp.display()))?;
    if let Ok(meta) = fs::metadata(path) {
        let _ = fs::set_permissions(&tmp, meta.permissions());
    }
    fs::rename(&tmp, path).with_context(|| format!("replace {}", path.display()))
}

/// Total size of a tree in bytes. Symlinks are not followed.
pub fn dir_size(path: &Path) -> u64 {
    let Ok(meta) = fs::symlink_metadata(path) else { return 0 };
    if !meta.is_dir() {
        return meta.len();
    }
    let mut total = 0;
    let mut stack = vec![path.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(rd) = fs::read_dir(&dir) else { continue };
        for entry in rd.flatten() {
            let Ok(m) = entry.metadata() else { continue };
            if m.is_dir() {
                stack.push(entry.path());
            } else {
                total += m.len();
            }
        }
    }
    total
}

pub fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = bytes as f64;
    let mut i = 0;
    while v >= 1024.0 && i < UNITS.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 { format!("{bytes} B") } else { format!("{v:.1} {}", UNITS[i]) }
}

pub fn is_executable(path: &Path) -> bool {
    fs::metadata(path).map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0).unwrap_or(false)
}

/// Run a parser (wrestool, icotool, magick) over untrusted game files: no
/// network, empty home, `/` read-only, only `out_dir` writable.
pub fn run_sandboxed<S: AsRef<OsStr>>(cmd: &[S], out_dir: &Path) -> io::Result<Output> {
    let uid = fs::metadata("/proc/self").map(|m| std::os::unix::fs::MetadataExt::uid(&m)).unwrap_or(1000);
    let run = format!("/run/user/{uid}");
    let home = std::env::var("HOME").unwrap_or_else(|_| "/home".into());
    let out = out_dir.as_os_str();
    let mut c = Command::new("bwrap");
    c.args(["--unshare-all", "--die-with-parent", "--new-session"])
        .args(["--ro-bind", "/", "/", "--dev", "/dev", "--proc", "/proc", "--tmpfs", "/tmp"])
        .args(["--tmpfs", &home, "--tmpfs", &run])
        .arg("--bind")
        .arg(out)
        .arg(out)
        .arg("--chdir")
        .arg(out)
        .args(cmd)
        .stdin(Stdio::null());
    c.output()
}

/// Start a program that outlives GamMa (a game, Steam, a file manager): own
/// process group, no inherited stdio.
pub fn spawn_detached(cmd: &mut Command) -> Result<()> {
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).process_group(0);
    let prog = format!("{:?}", cmd.get_program());
    let mut child = cmd.spawn().with_context(|| format!("start {prog}"))?;
    // reap it in the background so it doesn't linger as a zombie
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

/// `xdg-open` a folder or file.
pub fn open_path(path: &Path) -> Result<()> {
    if !path.exists() {
        bail!("{} doesn't exist", path.display());
    }
    spawn_detached(Command::new("xdg-open").arg(path))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn network_mounts_from_proc() {
        let t = "/dev/nvme0n1p2 / ext4 rw 0 0\n\
                 //nas/G /mnt/share cifs rw,vers=2.0 0 0\n\
                 nas:/export /mnt/My\\040Games nfs4 rw 0 0\n\
                 u@h:/x /home/u/remote fuse.sshfs rw 0 0\n\
                 tmpfs /tmp tmpfs rw 0 0\n";
        assert_eq!(
            parse_network_mounts(t),
            [PathBuf::from("/mnt/share"), PathBuf::from("/mnt/My Games"), PathBuf::from("/home/u/remote")]
        );
    }

    #[test]
    fn resolve_handles_missing_tail() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        let p = base.join("gone/./x/../Game.exe");
        assert_eq!(resolve(&p), base.join("gone/Game.exe"));
    }

    #[test]
    fn inside_matches_folder_and_children_only() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        let game = base.join("Game");
        assert!(is_inside(&game.join("a/b.exe"), &game));
        assert!(is_inside(&game, &game));
        assert!(!is_inside(&base.join("Game2/b.exe"), &game));
        assert!(!is_inside(Path::new(""), &game));
    }

    #[test]
    fn deletion_guard() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        let env = Env::new(&base.join("home"), &base.join("games"));
        fs::create_dir_all(env.saves_dir.join("Game")).unwrap();
        for bad in ["/", "/opt", "/mnt/data", "/home"] {
            assert!(check_deletable(Path::new(bad), &env).is_err(), "{bad}");
        }
        assert!(check_deletable(&env.home, &env).is_err());
        assert!(check_deletable(&env.libraries[0], &env).is_err());
        assert!(check_deletable(&env.saves_dir, &env).is_err());
        assert!(check_deletable(&env.saves_dir.join("Game"), &env).is_ok());
        assert!(check_deletable(&env.libraries[0].join("Game"), &env).is_ok());
    }

    #[test]
    fn sizes() {
        assert_eq!(human_size(512), "512 B");
        assert_eq!(human_size(1536), "1.5 KB");
    }
}
