//! Linux: a program's icon by the freedesktop rules, kept small. The `.desktop` file whose
//! `Exec=` program is this one (by path, resolved path, or bare name) names an `Icon=`; that is
//! an absolute PNG, or a name looked up as a PNG in the hicolor theme (the size nearest at or
//! above the one asked for) and then in `pixmaps`. SVG-only icons give `None`.
//!
//! The lookup is pure over the folders it is given ([`find`]); [`load`] supplies the usual ones
//! (`$XDG_DATA_HOME`, `$XDG_DATA_DIRS`, snap's and flatpak's exports).

use std::fs;
use std::path::{Path, PathBuf};

use super::{IconImage, MAX_ENTRY_BYTES, decode_png};

/// `.desktop` files over this are skipped, and at most this many are read per folder.
const MAX_DESKTOP_BYTES: u64 = 256 * 1024;
const MAX_DESKTOP_FILES: usize = 4000;
/// hicolor's fixed sizes, smallest first.
const SIZES: [u32; 9] = [16, 22, 24, 32, 48, 64, 96, 128, 256];

/// The data folders searched, most specific first (each has `applications/` and `icons/`).
pub fn data_dirs() -> Vec<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let mut out = Vec::new();
    match std::env::var_os("XDG_DATA_HOME") {
        Some(d) if !d.is_empty() => out.push(PathBuf::from(d)),
        _ => out.extend(home.as_ref().map(|h| h.join(".local/share"))),
    }
    out.extend(home.as_ref().map(|h| h.join(".local/share/flatpak/exports/share")));
    out.push(PathBuf::from("/var/lib/flatpak/exports/share"));
    out.push(PathBuf::from("/var/lib/snapd/desktop"));
    let sys = std::env::var("XDG_DATA_DIRS").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    out.extend(sys.split(':').filter(|s| s.starts_with('/')).map(PathBuf::from));
    out
}

/// The icon of the program at `exe`, from the usual folders. Reads files: call from a worker.
pub fn load(exe: &Path, px: u32) -> Option<IconImage> {
    let file = find(exe, &data_dirs(), px)?;
    read_png(&file)
}

fn read_png(file: &Path) -> Option<IconImage> {
    if fs::metadata(file).ok()?.len() > MAX_ENTRY_BYTES as u64 {
        return None;
    }
    decode_png(&fs::read(file).ok()?)
}

/// The PNG to show for `exe`, searching `dirs` (see [`data_dirs`]).
pub fn find(exe: &Path, dirs: &[PathBuf], px: u32) -> Option<PathBuf> {
    let icon = icon_name(exe, dirs)?;
    if icon.starts_with('/') {
        let p = PathBuf::from(&icon);
        return p.extension().is_some_and(|e| e.eq_ignore_ascii_case("png")).then_some(p).filter(|p| p.is_file());
    }
    if icon.contains('/') || icon.contains("..") {
        return None;
    }
    let mut sizes: Vec<u32> = SIZES.to_vec();
    sizes.sort_by_key(|&s| if s >= px { (0, s) } else { (1, u32::MAX - s) });
    for size in sizes {
        for d in dirs {
            let p = d.join(format!("icons/hicolor/{size}x{size}/apps/{icon}.png"));
            if p.is_file() {
                return Some(p);
            }
        }
    }
    for d in dirs {
        let p = d.join(format!("pixmaps/{icon}.png"));
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

/// The `Icon=` of the first `.desktop` file (in `dirs`' `applications/`) that runs `exe`.
pub fn icon_name(exe: &Path, dirs: &[PathBuf]) -> Option<String> {
    let real = fs::canonicalize(exe).ok();
    let name = exe.file_name()?.to_str()?;
    for d in dirs {
        let Ok(rd) = fs::read_dir(d.join("applications")) else { continue };
        for entry in rd.flatten().take(MAX_DESKTOP_FILES) {
            let p = entry.path();
            if !p.extension().is_some_and(|e| e == "desktop") {
                continue;
            }
            if !fs::metadata(&p).is_ok_and(|m| m.is_file() && m.len() <= MAX_DESKTOP_BYTES) {
                continue;
            }
            let Ok(text) = fs::read_to_string(&p) else { continue };
            let Some((prog, icon)) = parse_desktop(&text) else { continue };
            let prog_path = Path::new(&prog);
            let hit = if prog_path.parent().is_some_and(|p| !p.as_os_str().is_empty()) {
                prog_path == exe || (real.is_some() && fs::canonicalize(prog_path).ok() == real)
            } else {
                prog == name
            };
            if hit {
                return Some(icon);
            }
        }
    }
    None
}

/// The `[Desktop Entry]` group's `Exec=` program (its first word, unquoted) and `Icon=`.
pub fn parse_desktop(text: &str) -> Option<(String, String)> {
    let mut in_entry = false;
    let (mut exec, mut icon) = (None, None);
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_entry = line == "[Desktop Entry]";
            continue;
        }
        if !in_entry {
            continue;
        }
        if let Some(v) = line.strip_prefix("Exec=") {
            let v = v.trim_start();
            let prog = match v.strip_prefix('"') {
                Some(rest) => rest.split('"').next(),
                None => v.split_whitespace().next(),
            };
            exec = prog.filter(|p| !p.is_empty()).map(str::to_owned);
        } else if let Some(v) = line.strip_prefix("Icon=") {
            icon = Some(v.trim().to_owned()).filter(|s| !s.is_empty());
        }
    }
    Some((exec?, icon?))
}

#[cfg(test)]
mod tests {
    use super::super::tests::png_bytes;
    use super::*;

    #[test]
    fn parses_the_desktop_entry_group_only() {
        let t = "[Desktop Entry]\nName=Code\nExec=/usr/share/code/code --unity-launch %F\nIcon=vscode\n[Desktop Action new]\nExec=other\nIcon=x\n";
        assert_eq!(parse_desktop(t), Some(("/usr/share/code/code".into(), "vscode".into())));
        assert_eq!(
            parse_desktop("[Desktop Entry]\nExec=\"/opt/My App/app\" %U\nIcon=/opt/app.png\n"),
            Some(("/opt/My App/app".into(), "/opt/app.png".into()))
        );
        assert_eq!(parse_desktop("[Desktop Entry]\nExec=zed\n"), None);
        assert_eq!(parse_desktop("garbage\n\0\0"), None);
    }

    #[test]
    fn finds_the_hicolor_png_nearest_above_the_size() {
        let root = tempfile::tempdir().unwrap();
        let share = root.path().join("share");
        let bin = root.path().join("bin");
        fs::create_dir_all(share.join("applications")).unwrap();
        fs::create_dir_all(&bin).unwrap();
        let exe = bin.join("myedit");
        fs::write(&exe, "").unwrap();
        fs::write(share.join("applications/myedit.desktop"), format!("[Desktop Entry]\nExec={} %F\nIcon=myedit\n", exe.display())).unwrap();
        for s in [16u32, 48, 128] {
            let d = share.join(format!("icons/hicolor/{s}x{s}/apps"));
            fs::create_dir_all(&d).unwrap();
            fs::write(d.join("myedit.png"), png_bytes(s, s, [1, 2, 3, 255])).unwrap();
        }
        let dirs = vec![share.clone()];
        let found = find(&exe, &dirs, 32).unwrap();
        assert!(found.ends_with("48x48/apps/myedit.png"), "{found:?}");
        assert!(find(&exe, &dirs, 512).unwrap().ends_with("128x128/apps/myedit.png"));
        assert_eq!(read_png(&found).unwrap().width, 48);
        // Another program, or a name that tries to leave the theme, gives nothing.
        assert!(find(&bin.join("other"), &dirs, 32).is_none());
        fs::write(share.join("applications/myedit.desktop"), format!("[Desktop Entry]\nExec={}\nIcon=../../x\n", exe.display())).unwrap();
        assert!(find(&exe, &dirs, 32).is_none());
    }
}
