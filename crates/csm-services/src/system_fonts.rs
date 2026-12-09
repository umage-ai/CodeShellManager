//! The fonts installed on this computer, by family name: the terminal font picker's list and the
//! lookup behind `TerminalFontFamily` (issue #193).
//!
//! [`scan`] and [`catalog`] read the font folders: call them from a worker, never the UI thread.
//! A file is read sparsely (only the tables that name and measure a face, never its glyphs) and
//! parsed with swash under `catch_unwind`; a damaged or odd file is skipped, never a crash. The
//! face this finds is still untrusted: the UI loads and validates it before drawing with it.

use std::collections::BTreeMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use swash::{FontDataRef, FontRef, StringId};

pub use csm_core::terminal_font::BUILTIN_FAMILY;

/// One face of a family: where it is, and what it looks like.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FaceInfo {
    pub path: PathBuf,
    /// The face's index in a collection (`.ttc`); 0 in a single-face file.
    pub index: usize,
    /// The OS/2 weight class (400 = regular).
    pub weight: u16,
    pub italic: bool,
    /// Normal width (not condensed or expanded).
    pub normal_width: bool,
    pub monospace: bool,
}

/// A family and its faces.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Family {
    pub name: String,
    /// Its upright regular face is monospace (or, lacking one, any face is).
    pub monospace: bool,
    pub faces: Vec<FaceInfo>,
}

impl Family {
    /// The face to draw a terminal with: upright, normal width, closest to weight 400.
    pub fn regular(&self) -> Option<&FaceInfo> {
        self.faces.iter().min_by_key(|f| (f.italic, !f.normal_width, f.weight.abs_diff(400), f.path.clone(), f.index))
    }
}

/// The installed families, monospace ones first, then by name (case-insensitive).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Catalog {
    pub families: Vec<Family>,
}

impl Catalog {
    /// Builds a catalog from faces found on disk: grouped by family (case-insensitive), the
    /// built-in font's family left out (its name always means the built-in font).
    pub fn from_faces(faces: Vec<(String, FaceInfo)>) -> Catalog {
        let mut by_key: BTreeMap<String, Family> = BTreeMap::new();
        for (name, face) in faces {
            let name = name.trim().to_owned();
            if name.is_empty()
                || name.starts_with('.')
                || csm_core::terminal_font::is_builtin_name(&name)
                || csm_core::terminal_font::is_legacy_list(&name)
            {
                continue;
            }
            let fam = by_key.entry(name.to_lowercase()).or_insert_with(|| Family { name, monospace: false, faces: Vec::new() });
            if !fam.faces.contains(&face) {
                fam.faces.push(face);
            }
        }
        let mut families: Vec<Family> = by_key
            .into_values()
            .map(|mut f| {
                f.monospace = f.regular().is_some_and(|r| r.monospace) || f.faces.iter().any(|x| x.monospace && !x.italic);
                f
            })
            .collect();
        families.sort_by_key(|f| (!f.monospace, f.name.to_lowercase()));
        Catalog { families }
    }

    /// A family by name, case-insensitively.
    pub fn find(&self, name: &str) -> Option<&Family> {
        let n = name.trim();
        self.families.iter().find(|f| f.name.eq_ignore_ascii_case(n) || f.name.to_lowercase() == n.to_lowercase())
    }

    /// Up to `max` family names that look like `name` (contain it, or it contains them), monospace
    /// ones first: for the error that says a family is not installed.
    pub fn suggestions(&self, name: &str, max: usize) -> Vec<&str> {
        let n = name.trim().to_lowercase();
        if n.is_empty() {
            return Vec::new();
        }
        let first_word = n.split_whitespace().next().unwrap_or_default().to_owned();
        self.families
            .iter()
            .filter(|f| {
                let l = f.name.to_lowercase();
                l.contains(&n) || n.contains(&l) || (first_word.len() >= 3 && l.contains(&first_word))
            })
            .map(|f| f.name.as_str())
            .take(max)
            .collect()
    }
}

/// Where this OS keeps fonts: the system's and the user's own folders.
pub fn font_dirs() -> Vec<PathBuf> {
    let env = |k: &str| std::env::var_os(k).map(PathBuf::from);
    let mut dirs = Vec::new();
    if cfg!(windows) {
        dirs.extend(env("WINDIR").map(|w| w.join("Fonts")));
        dirs.extend(env("LOCALAPPDATA").map(|l| l.join("Microsoft").join("Windows").join("Fonts")));
    } else if cfg!(target_os = "macos") {
        dirs.push(PathBuf::from("/System/Library/Fonts"));
        dirs.push(PathBuf::from("/Library/Fonts"));
        dirs.extend(env("HOME").map(|h| h.join("Library").join("Fonts")));
    } else {
        dirs.push(PathBuf::from("/usr/share/fonts"));
        dirs.push(PathBuf::from("/usr/local/share/fonts"));
        let data = env("XDG_DATA_HOME").filter(|p| p.is_absolute()).or_else(|| env("HOME").map(|h| h.join(".local").join("share")));
        dirs.extend(data.map(|d| d.join("fonts")));
        dirs.extend(env("HOME").map(|h| h.join(".fonts")));
    }
    dirs
}

/// Folder depth followed below a font folder (Linux nests them by foundry and format).
const MAX_DEPTH: usize = 6;
/// Font files read at most, over all folders.
const MAX_FILES: usize = 20_000;
/// A file larger than this is not read (the biggest CJK collections are about 100 MB).
const MAX_FILE_BYTES: u64 = 256 * 1024 * 1024;
/// Faces read at most from one collection.
const MAX_FACES_PER_FILE: usize = 64;
/// Tables read at most from one face's directory.
const MAX_TABLES: usize = 128;

/// Every font file under `dirs` (`.ttf`, `.otf`, `.ttc`, `.otc`), sorted. Folder links are not
/// followed (no loops); file links are.
pub fn font_files(dirs: &[PathBuf]) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack: Vec<(PathBuf, usize)> = dirs.iter().map(|d| (d.clone(), 0)).collect();
    while let Some((dir, depth)) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for e in entries.flatten() {
            if out.len() >= MAX_FILES {
                break;
            }
            let path = e.path();
            let Ok(kind) = e.file_type() else { continue };
            if kind.is_dir() {
                if depth < MAX_DEPTH {
                    stack.push((path, depth + 1));
                }
            } else if is_font_file(&path) {
                out.push(path);
            }
        }
    }
    out.sort();
    out.dedup();
    out
}

fn is_font_file(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| ["ttf", "otf", "ttc", "otc"].iter().any(|x| e.eq_ignore_ascii_case(x)))
}

/// Reads every font under `dirs`. Disk I/O: a worker's job.
pub fn scan(dirs: &[PathBuf]) -> Catalog {
    let mut faces = Vec::new();
    for path in font_files(dirs) {
        let Ok(data) = read_sparse(&path) else { continue };
        for (name, mut face) in faces_in(&data) {
            face.path.clone_from(&path);
            faces.push((name, face));
        }
    }
    Catalog::from_faces(faces)
}

static CACHE: Mutex<Option<Arc<Catalog>>> = Mutex::new(None);

/// The installed fonts, scanned once per run (again with `refresh`). Disk I/O on the first call:
/// a worker's job.
pub fn catalog(refresh: bool) -> Arc<Catalog> {
    if !refresh && let Some(c) = cached() {
        return c;
    }
    let c = Arc::new(scan(&font_dirs()));
    *CACHE.lock().unwrap_or_else(PoisonError::into_inner) = Some(c.clone());
    c
}

/// The catalog if a scan already ran (no I/O).
pub fn cached() -> Option<Arc<Catalog>> {
    CACHE.lock().unwrap_or_else(PoisonError::into_inner).clone()
}

/// The tables that name and measure a face: enough for swash's names, attributes, metrics,
/// character map and advances, without the glyph outlines.
const WANTED: [&[u8; 4]; 8] = [b"head", b"hhea", b"maxp", b"name", b"OS/2", b"post", b"cmap", b"hmtx"];

/// A font file with only the [`WANTED`] tables read: a buffer the file's size, zeros elsewhere,
/// so every offset in the file stays valid. Collections (`ttcf`) read each face's directory.
pub fn read_sparse(path: &Path) -> std::io::Result<Vec<u8>> {
    let mut f = std::fs::File::open(path)?;
    let len = f.metadata()?.len();
    if !(12..=MAX_FILE_BYTES).contains(&len) {
        return Err(std::io::Error::other("not a font file size"));
    }
    let mut buf = vec![0u8; usize::try_from(len).map_err(std::io::Error::other)?];
    fill(&mut f, &mut buf, 0, 12)?;
    let dirs: Vec<u32> = if buf.get(0..4) == Some(b"ttcf") {
        let n = usize::try_from(be_u32(&buf, 8)).unwrap_or(0).min(MAX_FACES_PER_FILE);
        fill(&mut f, &mut buf, 12, n * 4)?;
        (0..n).map(|i| be_u32(&buf, 12 + i * 4)).collect()
    } else {
        vec![0]
    };
    for dir in dirs {
        let dir = dir as usize;
        if fill(&mut f, &mut buf, dir, 12).is_err() {
            continue;
        }
        let tables = usize::from(be_u16(&buf, dir + 4)).min(MAX_TABLES);
        if fill(&mut f, &mut buf, dir + 12, tables * 16).is_err() {
            continue;
        }
        for i in 0..tables {
            let rec = dir + 12 + i * 16;
            let Some(tag) = buf.get(rec..rec + 4) else { continue };
            if !WANTED.iter().any(|w| w.as_slice() == tag) {
                continue;
            }
            let (offset, length) = (be_u32(&buf, rec + 8) as usize, be_u32(&buf, rec + 12) as usize);
            // A table outside the file is left as zeros: swash then reads it as empty.
            let _ = fill(&mut f, &mut buf, offset, length);
        }
    }
    Ok(buf)
}

/// Reads `len` bytes at `offset` into the same place of `buf`; an error when they are not all in it.
fn fill(f: &mut std::fs::File, buf: &mut [u8], offset: usize, len: usize) -> std::io::Result<()> {
    let end = offset.checked_add(len).ok_or_else(|| std::io::Error::other("range overflow"))?;
    let dst = buf.get_mut(offset..end).ok_or_else(|| std::io::Error::other("range past the end of the file"))?;
    f.seek(SeekFrom::Start(offset as u64))?;
    f.read_exact(dst)
}

fn be_u16(b: &[u8], at: usize) -> u16 {
    b.get(at..at + 2).and_then(|s| <[u8; 2]>::try_from(s).ok()).map_or(0, u16::from_be_bytes)
}

fn be_u32(b: &[u8], at: usize) -> u32 {
    b.get(at..at + 4).and_then(|s| <[u8; 4]>::try_from(s).ok()).map_or(0, u32::from_be_bytes)
}

/// The faces in font bytes (a whole file or a [`read_sparse`] one): family name and looks, the
/// path left empty. Faces without a family name or without Latin letters and digits are left out.
/// Never panics: a panic in the parser is caught and the file has no faces.
pub fn faces_in(data: &[u8]) -> Vec<(String, FaceInfo)> {
    std::panic::catch_unwind(|| {
        let Some(file) = FontDataRef::new(data) else { return Vec::new() };
        (0..file.len().min(MAX_FACES_PER_FILE)).filter_map(|i| file.get(i).and_then(|font| face_info(&font, i))).collect()
    })
    .unwrap_or_default()
}

fn face_info(font: &FontRef<'_>, index: usize) -> Option<(String, FaceInfo)> {
    let name = family_name(font)?;
    let charmap = font.charmap();
    let gids: Vec<u16> = ['i', 'M', '0', 'W', '.'].iter().map(|&c| charmap.map(c)).collect();
    // A terminal font draws letters and digits.
    if gids.get(1).copied().unwrap_or(0) == 0 || gids.get(2).copied().unwrap_or(0) == 0 {
        return None;
    }
    let gm = font.glyph_metrics(&[]);
    let advances: Vec<f32> = gids.iter().filter(|&&g| g != 0).map(|&g| gm.advance_width(g)).collect();
    let monospace = is_monospace(font.metrics(&[]).is_monospace, &advances);
    let (stretch, weight, style) = font.attributes().parts();
    Some((
        name,
        FaceInfo {
            path: PathBuf::new(),
            index,
            weight: weight.0,
            italic: style != swash::Style::Normal,
            normal_width: stretch.is_normal(),
            monospace,
        },
    ))
}

/// The family a face belongs to: its typographic family (name ID 16, which groups weights such
/// as "Cascadia Code SemiBold" under "Cascadia Code"), else its family (ID 1); English first.
pub fn family_name(font: &FontRef<'_>) -> Option<String> {
    let strings = font.localized_strings();
    [StringId::TypographicFamily, StringId::Family].into_iter().find_map(|id| {
        strings
            .find_by_id(id, Some("en"))
            .or_else(|| strings.find_by_id(id, None))
            .map(|s| s.to_string().trim().to_owned())
            .filter(|s| !s.is_empty() && !s.chars().any(char::is_control))
    })
}

/// Whether a face is monospace: by the advances of a few different glyphs (`i`, `M`, `0`, `W`,
/// `.`) when at least two were measured, all within half a percent; else by the font's own
/// fixed-pitch flag (`post.isFixedPitch`), which not every monospace font sets.
pub fn is_monospace(fixed_pitch_flag: bool, advances: &[f32]) -> bool {
    match advances {
        [first, rest @ ..] if !rest.is_empty() => *first > 0.0 && rest.iter().all(|a| (a - first).abs() <= first * 0.005),
        _ => fixed_pitch_flag,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn face(path: &str, weight: u16, italic: bool, monospace: bool) -> FaceInfo {
        FaceInfo { path: PathBuf::from(path), index: 0, weight, italic, normal_width: true, monospace }
    }

    #[test]
    fn monospace_goes_by_the_advances_and_falls_back_to_the_flag() {
        assert!(is_monospace(false, &[600.0, 600.0, 600.0, 600.0]));
        assert!(is_monospace(true, &[600.0, 601.0]));
        assert!(!is_monospace(true, &[230.0, 830.0, 550.0]), "advances beat a wrong flag");
        assert!(!is_monospace(false, &[0.0, 0.0]));
        assert!(is_monospace(true, &[600.0]));
        assert!(!is_monospace(false, &[]));
    }

    #[test]
    fn the_catalog_groups_by_family_lists_monospace_first_and_leaves_the_builtin_out() {
        let c = Catalog::from_faces(vec![
            ("Arial".into(), face("arial.ttf", 400, false, false)),
            ("Cascadia Code".into(), face("CascadiaCode-Italic.ttf", 400, true, true)),
            ("Cascadia Code".into(), face("CascadiaCode.ttf", 400, false, true)),
            ("cascadia code".into(), face("CascadiaCode-Bold.ttf", 700, false, true)),
            ("Consolas".into(), face("consola.ttf", 400, false, true)),
            ("JetBrains Mono".into(), face("JetBrainsMono.ttf", 400, false, true)),
            ("  ".into(), face("blank.ttf", 400, false, true)),
            (".SF NS Mono".into(), face("hidden.ttf", 400, false, true)),
        ]);
        let names: Vec<&str> = c.families.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["Cascadia Code", "Consolas", "Arial"]);
        let cascadia = c.find(" CASCADIA code").unwrap();
        assert_eq!(cascadia.faces.len(), 3);
        assert_eq!(cascadia.regular().unwrap().path, PathBuf::from("CascadiaCode.ttf"));
        assert!(c.find("JetBrains Mono").is_none());
        assert_eq!(c.suggestions("Cascadia", 5), ["Cascadia Code"]);
        assert_eq!(c.suggestions("Consolas Nerd Font", 5), ["Consolas"]);
        assert!(c.suggestions("", 5).is_empty());
    }

    #[test]
    fn regular_prefers_upright_normal_width_near_400() {
        let mut light = face("light.ttf", 300, false, true);
        light.normal_width = true;
        let mut condensed = face("cond.ttf", 400, false, true);
        condensed.normal_width = false;
        let fam = Family {
            name: "X".into(),
            monospace: true,
            faces: vec![face("it.ttf", 400, true, true), condensed, light.clone(), face("bold.ttf", 700, false, true)],
        };
        assert_eq!(fam.regular(), Some(&light));
    }

    #[test]
    fn garbage_is_no_faces_never_a_panic() {
        assert!(faces_in(&[]).is_empty());
        assert!(faces_in(b"not a font at all").is_empty());
        let mut ttc = b"ttcf\0\x01\0\0\xff\xff\xff\xff".to_vec();
        ttc.extend_from_slice(&[0xff; 64]);
        assert!(faces_in(&ttc).is_empty());
        // A real header with every table pointing past the end.
        let mut bad = vec![0, 1, 0, 0, 0, 3, 0, 0, 0, 0, 0, 0];
        for tag in [b"name", b"cmap", b"OS/2"] {
            bad.extend_from_slice(tag);
            bad.extend_from_slice(&[0, 0, 0, 0, 0x7f, 0xff, 0xff, 0xff, 0x7f, 0xff, 0xff, 0xff]);
        }
        assert!(faces_in(&bad).is_empty());
    }

    #[test]
    fn a_sparse_read_keeps_the_names_and_advances_of_a_real_font() {
        // The built-in font, as a file: read sparsely, it is a monospace "JetBrains Mono" face.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("JetBrainsMono-Regular.ttf");
        std::fs::write(&path, include_bytes!("../../csm-ui/assets/fonts/JetBrainsMono-Regular.ttf")).unwrap();
        let sparse = read_sparse(&path).unwrap();
        let faces = faces_in(&sparse);
        assert_eq!(faces.len(), 1);
        let (name, info) = &faces[0];
        assert_eq!(name, "JetBrains Mono");
        assert!(info.monospace && !info.italic && info.weight == 400, "{info:?}");
        // The built-in family is never listed as an installed one.
        let c = scan(&[dir.path().to_path_buf()]);
        assert!(c.families.is_empty());
        // A truncated copy is skipped, not a crash.
        std::fs::write(dir.path().join("cut.ttf"), &include_bytes!("../../csm-ui/assets/fonts/JetBrainsMono-Regular.ttf")[..300]).unwrap();
        assert!(scan(&[dir.path().to_path_buf()]).families.is_empty());
    }

    #[test]
    fn font_files_walks_folders_and_takes_only_font_extensions() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("truetype/dejavu")).unwrap();
        for f in ["a.TTF", "b.otf", "c.ttc", "truetype/dejavu/d.ttf", "e.woff2", "f.fon", "readme.txt"] {
            std::fs::write(dir.path().join(f), b"x").unwrap();
        }
        let got: Vec<String> = font_files(&[dir.path().to_path_buf(), dir.path().join("missing")])
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        let mut got = got;
        got.sort();
        assert_eq!(got, ["a.TTF", "b.otf", "c.ttc", "d.ttf"]);
    }

    #[cfg(windows)]
    #[test]
    fn this_windows_has_a_monospace_font() {
        let c = scan(&font_dirs());
        let mono: Vec<&str> = c.families.iter().filter(|f| f.monospace).map(|f| f.name.as_str()).collect();
        eprintln!("{} families, monospace: {mono:?}", c.families.len());
        assert!(
            c.find("Consolas").is_some_and(|f| f.monospace) || c.find("Cascadia Mono").is_some_and(|f| f.monospace),
            "{} families",
            c.families.len()
        );
        assert!(c.families.first().is_some_and(|f| f.monospace));
    }
}
