//! Fonts: loading (at start-up, or on a worker), cell metrics, glyph lookup with fallback, ligature shaping
//! and rasterization, all with swash (pure Rust).

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use swash::scale::image::Content;
use swash::scale::{Render, ScaleContext, Source, StrikeWith};
use swash::shape::ShapeContext;
use swash::zeno::{Angle, Format, Transform};
use swash::{CacheKey, FontRef};

pub struct Face {
    data: Arc<Vec<u8>>,
    offset: u32,
    key: CacheKey,
    pub name: String,
    has_wght: bool,
    /// The embedded JetBrains Mono ([`embedded_mono`]): its `0` gets a slash by default.
    builtin: bool,
}

impl Face {
    fn font(&self) -> FontRef<'_> {
        FontRef { data: &self.data, offset: self.offset, key: self.key }
    }

    /// Whether this is the embedded JetBrains Mono.
    pub fn is_builtin(&self) -> bool {
        self.builtin
    }
}

/// Reads a font file. Disk I/O: call before the UI starts or off the UI thread.
pub fn load_face(path: &Path, index: usize) -> Result<Face, String> {
    let data = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    face_from_bytes(data, index, name).ok_or_else(|| format!("{}: not a font", path.display()))
}

/// A face from font bytes already in memory (an embedded font, or a file read earlier).
pub fn face_from_bytes(data: Vec<u8>, index: usize, name: String) -> Option<Face> {
    let font = FontRef::from_index(&data, index)?;
    let (offset, key) = (font.offset, font.key);
    let has_wght = font.variations().any(|v| v.tag() == swash::tag_from_bytes(b"wght"));
    Some(Face { data: Arc::new(data), offset, key, name, has_wght, builtin: false })
}

/// Checks a face from an untrusted source (an add-on theme's font) by measuring it, shaping sample
/// text and rasterising a spread of glyphs, all under `catch_unwind`: a malformed font can panic
/// inside the shaper or rasteriser, and that must never happen on the UI thread. CPU work: call it
/// off the UI thread. Returns the face back when it is safe to use.
pub fn validate_face(face: Face) -> Result<Face, String> {
    let name = face.name.clone();
    let counted = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| usize::from(face.font().metrics(&[]).glyph_count)));
    let glyph_count = counted.map_err(|_| format!("{name}: its tables could not be read"))?.min(3000);
    let mut fonts = FontSet::new(face, Vec::new(), 13.0, true);
    let measured = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| fonts.metrics(1.0)));
    if measured.is_err() {
        return Err(format!("{name}: its metrics could not be read"));
    }
    for style in [Style::default(), Style { bold: true, italic: true }] {
        for px in [13.0f32, 26.0] {
            if fonts.try_shape_run("Hello, World! 0123456789 fi -> => == != {}[]()", style, px).is_none() {
                return Err(format!("{name}: the shaper failed on it"));
            }
            for gid in 0..=glyph_count {
                let gid = u16::try_from(gid).unwrap_or(u16::MAX);
                if fonts.try_rasterize(0, gid, style, px).is_err() {
                    return Err(format!("{name}: glyph {gid} failed to render"));
                }
            }
        }
    }
    Ok(fonts.primary)
}

/// Parses and validates font bytes on a worker thread; the result arrives on the channel. A panic
/// anywhere in it is an `Err`, never a crash.
pub fn spawn_validation(bytes: Arc<Vec<u8>>, name: &str) -> std::sync::mpsc::Receiver<Result<Face, String>> {
    let name = name.to_owned();
    spawn_face_job(name.clone(), move || {
        let face = face_from_bytes(bytes.as_ref().clone(), 0, name.clone()).ok_or_else(|| format!("{name}: not a font"))?;
        validate_face(face)
    })
}

/// Finds an installed family (`TerminalFontFamily`), reads its regular face and validates it, all
/// on a worker thread: the font folders are scanned once per run (again when the family is not in
/// the last scan), and a picked font is as untrusted as a theme's. The face is named after the
/// family. A panic anywhere in it is an `Err`, never a crash.
pub fn spawn_family_load(family: &str) -> std::sync::mpsc::Receiver<Result<Face, String>> {
    let family = family.trim().to_owned();
    spawn_face_job(family.clone(), move || {
        let cached = csm_services::system_fonts::cached();
        let found =
            |c: &csm_services::system_fonts::Catalog| c.find(&family).and_then(|f| f.regular().map(|r| (f.name.clone(), r.path.clone(), r.index)));
        let hit = cached.as_deref().and_then(found).or_else(|| found(&csm_services::system_fonts::catalog(cached.is_some())));
        let (name, path, index) = hit.ok_or_else(|| format!("“{family}” is not installed on this computer"))?;
        let data = std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        let face = face_from_bytes(data, index, name.clone()).ok_or_else(|| format!("{}: not a font", path.display()))?;
        validate_face(face)
    })
}

/// Runs `job` on a worker; its result (or the panic it caused, as an `Err`) arrives on the channel.
fn spawn_face_job(name: String, job: impl FnOnce() -> Result<Face, String> + Send + 'static) -> std::sync::mpsc::Receiver<Result<Face, String>> {
    let (tx, rx) = std::sync::mpsc::channel();
    let spawned = std::thread::Builder::new().name("csm-font-check".into()).spawn({
        let tx = tx.clone();
        move || {
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(job));
            let _ = tx.send(r.unwrap_or_else(|_| Err(format!("{name}: it crashed the font reader"))));
        }
    });
    if let Err(e) = spawned {
        let _ = tx.send(Err(format!("could not start the font check: {e}")));
    }
    rx
}

/// JetBrains Mono, embedded (OFL, `assets/fonts`): the terminal font of the design, and a primary
/// face that needs no disk access, so tests and first frames never wait on I/O.
pub static JETBRAINS_MONO: &[u8] = include_bytes!("../../assets/fonts/JetBrainsMono-Regular.ttf");

/// The embedded JetBrains Mono face. `None` only if the embedded bytes were corrupted.
pub fn embedded_mono() -> Option<Face> {
    face_from_bytes(JETBRAINS_MONO.to_vec(), 0, "JetBrainsMono-Regular.ttf".to_string()).map(|f| Face { builtin: true, ..f })
}

/// This system's fonts: monospace primaries (first that loads wins) and the fallback stack for
/// emoji, symbols and CJK. Paths only; loading them is disk I/O. Paths that do not exist fail to
/// load and are skipped.
pub fn default_paths() -> (Vec<PathBuf>, Vec<(PathBuf, usize)>) {
    if cfg!(target_os = "macos") {
        mac_paths()
    } else if cfg!(windows) {
        windows_paths(std::env::var_os("WINDIR").map(|w| PathBuf::from(w).join("Fonts")).unwrap_or_default())
    } else {
        linux_paths()
    }
}

fn windows_paths(fonts: PathBuf) -> (Vec<PathBuf>, Vec<(PathBuf, usize)>) {
    let primary = vec![fonts.join("CascadiaCode.ttf"), fonts.join("CascadiaMono.ttf"), fonts.join("consola.ttf")];
    let fallbacks = vec![
        (fonts.join("seguiemj.ttf"), 0),
        (fonts.join("seguisym.ttf"), 0),
        (fonts.join("msyh.ttc"), 0),
        (fonts.join("YuGothM.ttc"), 0),
        (fonts.join("malgun.ttf"), 0),
    ];
    (primary, fallbacks)
}

/// macOS: the fonts every install has in `/System/Library/Fonts`.
fn mac_paths() -> (Vec<PathBuf>, Vec<(PathBuf, usize)>) {
    let sys = Path::new("/System/Library/Fonts");
    let primary = vec![sys.join("SFNSMono.ttf"), sys.join("Menlo.ttc")];
    let fallbacks = vec![
        (sys.join("Apple Color Emoji.ttc"), 0),
        (sys.join("Apple Symbols.ttf"), 0),
        // Chinese (PingFang SC), Japanese (Hiragino Sans), Korean, then a broad last resort.
        (sys.join("PingFang.ttc"), 0),
        (sys.join("Hiragino Sans GB.ttc"), 0),
        (sys.join("ヒラギノ角ゴシック W3.ttc"), 0),
        (sys.join("AppleSDGothicNeo.ttc"), 0),
        (sys.join("Supplemental").join("Arial Unicode.ttf"), 0),
    ];
    (primary, fallbacks)
}

/// Linux: Noto and DejaVu where Debian/Ubuntu, Fedora and Arch install them (only one of each
/// set exists on a given system).
fn linux_paths() -> (Vec<PathBuf>, Vec<(PathBuf, usize)>) {
    let at = |paths: &[&str]| paths.iter().map(PathBuf::from).collect::<Vec<_>>();
    let primary = at(&[
        "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf",
        "/usr/share/fonts/dejavu-sans-mono-fonts/DejaVuSansMono.ttf",
        "/usr/share/fonts/TTF/DejaVuSansMono.ttf",
        "/usr/share/fonts/truetype/liberation/LiberationMono-Regular.ttf",
    ]);
    let fallbacks = at(&[
        // Emoji
        "/usr/share/fonts/truetype/noto/NotoColorEmoji.ttf",
        "/usr/share/fonts/google-noto-color-emoji-fonts/NotoColorEmoji.ttf",
        "/usr/share/fonts/noto/NotoColorEmoji.ttf",
        // CJK (the collection's first face, JP, covers Chinese and Korean too)
        "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/google-noto-sans-cjk-fonts/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/google-noto-sans-cjk-vf-fonts/NotoSansCJK-VF.ttc",
        "/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc",
        // Symbols and everything else DejaVu covers
        "/usr/share/fonts/truetype/noto/NotoSansSymbols2-Regular.ttf",
        "/usr/share/fonts/google-noto/NotoSansSymbols2-Regular.ttf",
        "/usr/share/fonts/noto/NotoSansSymbols2-Regular.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
        "/usr/share/fonts/dejavu-sans-fonts/DejaVuSans.ttf",
        "/usr/share/fonts/TTF/DejaVuSans.ttf",
    ]);
    (primary, fallbacks.into_iter().map(|p| (p, 0)).collect())
}

#[cfg(test)]
mod path_tests {
    use super::*;

    fn names(list: &[(PathBuf, usize)]) -> Vec<String> {
        list.iter().filter_map(|(p, _)| p.file_name().map(|n| n.to_string_lossy().into_owned())).collect()
    }

    #[test]
    fn every_os_has_emoji_and_cjk_fallbacks() {
        let (primary, fb) = windows_paths(PathBuf::from("C:/Windows/Fonts"));
        assert!(!primary.is_empty());
        assert!(names(&fb).contains(&"seguiemj.ttf".to_owned()) && names(&fb).contains(&"msyh.ttc".to_owned()));
        let (primary, fb) = mac_paths();
        assert!(!primary.is_empty());
        let n = names(&fb);
        assert!(n.contains(&"Apple Color Emoji.ttc".to_owned()) && n.contains(&"PingFang.ttc".to_owned()), "{n:?}");
        let (primary, fb) = linux_paths();
        assert!(!primary.is_empty());
        let n = names(&fb);
        assert!(
            n.contains(&"NotoColorEmoji.ttf".to_owned())
                && n.contains(&"NotoSansCJK-Regular.ttc".to_owned())
                && n.contains(&"DejaVuSans.ttf".to_owned()),
            "{n:?}"
        );
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Style {
    pub bold: bool,
    pub italic: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CellMetrics {
    /// Font size in physical pixels.
    pub px: f32,
    pub cell_w: f32,
    pub cell_h: f32,
    /// Baseline offset from the cell top.
    pub baseline: f32,
    pub underline: f32,
    pub stroke: f32,
}

#[derive(Debug, Clone, Copy)]
pub struct Shaped {
    pub char_index: u16,
    pub gid: u16,
    pub x: f32,
    pub y: f32,
}

pub struct RasterGlyph {
    pub left: i32,
    pub top: i32,
    pub width: usize,
    pub height: usize,
    /// Premultiplied RGBA.
    pub rgba: Vec<u8>,
    pub color: bool,
}

pub struct FontSet {
    primary: Face,
    /// The face the app started with, while another (a picked family's, a theme's) is the primary.
    original: Option<Face>,
    fallbacks: Vec<Face>,
    pub size_pt: f32,
    pub ligatures: bool,
    /// How glyph coverage becomes alpha (hinting and the coverage curve). Changing it after glyphs
    /// were rasterised needs an atlas clear.
    pub coverage: Coverage,
    /// Draws a slash through the primary face's `0`. At terminal sizes a `0` is about 6x8 pixels
    /// and its own mark (a dot or short stroke inside) fills in, leaving a shape that reads as an
    /// `8`; a stroke across the whole glyph survives. Changing it after glyphs were rasterised
    /// needs an atlas clear.
    pub slashed_zero: bool,
    /// The primary face was given on the command line (`--font`): it wins over the
    /// `TerminalFontFamily` setting and a theme's font for this run.
    pub pinned: bool,
    lookup: HashMap<char, Option<(u8, u16)>>,
    shape_ctx: ShapeContext,
    scale_ctx: ScaleContext,
    shape_cache: HashMap<u64, Arc<Vec<Shaped>>>,
    metrics: HashMap<u32, CellMetrics>,
    pub shaped_runs: u64,
    /// Fallback faces still to load ([`FontSet::load_fallbacks_later`]): the files to read, until
    /// the first [`FontSet::poll_fallbacks`] hands them to a worker, then the worker's answer.
    fallbacks_later: FallbacksLater,
}

/// Where the fallback faces that load after the window is up stand.
enum FallbacksLater {
    None,
    Paths(Vec<(PathBuf, usize)>),
    Loading(std::sync::mpsc::Receiver<Vec<Face>>),
}

const WGHT_BOLD: [(&[u8; 4], f32); 1] = [(b"wght", 700.0)];
const SHAPE_CACHE_MAX: usize = 50_000;

/// Reads fallback font files on a worker (tens of MB of disk reads: never on the UI thread). The
/// faces that load arrive on the channel, in order; files that fail are skipped, and a panic
/// arrives as no faces.
pub fn spawn_fallback_load(paths: Vec<(PathBuf, usize)>) -> std::sync::mpsc::Receiver<Vec<Face>> {
    let (tx, rx) = std::sync::mpsc::channel();
    let job = move || {
        let r =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| paths.iter().filter_map(|(p, i)| load_face(p, *i).ok()).collect::<Vec<_>>()));
        let _ = tx.send(r.unwrap_or_default());
    };
    if let Err(e) = std::thread::Builder::new().name("csm-font-fallbacks".into()).spawn(job) {
        log::warn!("fonts: could not start the fallback loader: {e}; no fallback fonts");
    }
    rx
}

impl FontSet {
    /// Loads these fallback faces on a worker, started by the first [`FontSet::poll_fallbacks`]
    /// (the first frame), so start-up never waits on them. Until they arrive the primary face
    /// alone draws.
    pub fn load_fallbacks_later(&mut self, paths: Vec<(PathBuf, usize)>) {
        self.fallbacks_later = FallbacksLater::Paths(paths);
    }

    /// Whether fallback faces are still to come.
    pub fn fallbacks_pending(&self) -> bool {
        !matches!(self.fallbacks_later, FallbacksLater::None)
    }

    /// Starts the fallback load if it has not started, and takes the faces once they are read.
    /// True when they just arrived: glyphs and meshes drawn without them are stale (lookups and
    /// shapes are dropped here; the caller clears the atlas, which rebuilds every mesh).
    pub fn poll_fallbacks(&mut self) -> bool {
        match std::mem::replace(&mut self.fallbacks_later, FallbacksLater::None) {
            FallbacksLater::None => false,
            FallbacksLater::Paths(paths) => {
                self.fallbacks_later = FallbacksLater::Loading(spawn_fallback_load(paths));
                false
            }
            FallbacksLater::Loading(rx) => match rx.try_recv() {
                Ok(faces) => {
                    self.fallbacks.extend(faces);
                    self.lookup.clear();
                    self.shape_cache.clear();
                    true
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    self.fallbacks_later = FallbacksLater::Loading(rx);
                    false
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => false,
            },
        }
    }

    pub fn new(primary: Face, fallbacks: Vec<Face>, size_pt: f32, ligatures: bool) -> Self {
        Self {
            primary,
            original: None,
            fallbacks,
            size_pt,
            ligatures,
            coverage: Coverage::default(),
            slashed_zero: true,
            pinned: false,
            lookup: HashMap::new(),
            shape_ctx: ShapeContext::new(),
            scale_ctx: ScaleContext::new(),
            shape_cache: HashMap::new(),
            metrics: HashMap::new(),
            shaped_runs: 0,
            fallbacks_later: FallbacksLater::None,
        }
    }

    /// Makes another face the primary one (`Some`: a picked family's or a theme's, validated), or
    /// brings back the one the app started with (`None`). Everything keyed by the old face is
    /// dropped; the caller clears the atlas.
    pub fn use_face(&mut self, face: Option<Face>) {
        match face {
            Some(f) => {
                let old = std::mem::replace(&mut self.primary, f);
                self.original.get_or_insert(old);
            }
            None => match self.original.take() {
                Some(o) => self.primary = o,
                None => return,
            },
        }
        self.lookup.clear();
        self.shape_cache.clear();
        self.metrics.clear();
    }

    /// Whether the primary face is the embedded JetBrains Mono (its `0` is slashed by default).
    pub fn primary_is_builtin(&self) -> bool {
        self.primary.builtin
    }

    /// The primary face's name: the family for a picked font, the file name otherwise.
    pub fn primary_name(&self) -> &str {
        &self.primary.name
    }

    pub fn describe(&self) -> String {
        let fb: Vec<&str> = self.fallbacks.iter().map(|f| f.name.as_str()).collect();
        format!("{} {}pt (fallbacks: {})", self.primary.name, self.size_pt, fb.join(", "))
    }

    fn face(&self, idx: u8) -> &Face {
        if idx == 0 { &self.primary } else { self.fallbacks.get(usize::from(idx) - 1).unwrap_or(&self.primary) }
    }

    /// Cell metrics at a display scale (pixels per point). Cell sizes are whole pixels so the grid
    /// never drifts.
    pub fn metrics(&mut self, ppp: f32) -> CellMetrics {
        let px = (self.size_pt * ppp).max(4.0);
        if let Some(m) = self.metrics.get(&px.to_bits()) {
            return *m;
        }
        let font = self.primary.font();
        let m = font.metrics(&[]).scale(px);
        let gid = font.charmap().map('0');
        let adv = font.glyph_metrics(&[]).scale(px).advance_width(gid);
        let cell_w = adv.round().max(1.0);
        let cell_h = (m.ascent + m.descent + m.leading).ceil().max(1.0);
        let baseline = (m.ascent + m.leading / 2.0).round();
        let stroke = m.stroke_size.round().max(1.0);
        let underline = (baseline - m.underline_offset).round().min(cell_h - stroke);
        let cm = CellMetrics { px, cell_w, cell_h, baseline, underline, stroke };
        self.metrics.insert(px.to_bits(), cm);
        cm
    }

    /// Which face draws `c`, and its glyph id there. Primary first, then fallbacks in order.
    pub fn lookup(&mut self, c: char) -> Option<(u8, u16)> {
        if let Some(hit) = self.lookup.get(&c) {
            return *hit;
        }
        let mut found = None;
        let gid = self.primary.font().charmap().map(c);
        if gid != 0 {
            found = Some((0u8, gid));
        } else {
            for (i, f) in self.fallbacks.iter().enumerate() {
                let gid = f.font().charmap().map(c);
                if gid != 0 {
                    found = Some((u8::try_from(i + 1).unwrap_or(0), gid));
                    break;
                }
            }
        }
        self.lookup.insert(c, found);
        found
    }

    /// Shapes a run of primary-font text with ligatures (`calt`, `liga`). One entry per output
    /// glyph, positioned relative to the run start; `char_index` is the source character.
    pub fn shape_run(&mut self, text: &str, style: Style, px: f32) -> Arc<Vec<Shaped>> {
        match self.try_shape_run(text, style, px) {
            Some(v) => v,
            // The shaper panicked on this font (a malformed face): every character falls back to
            // plain per-cell drawing (gid 0 is drawn by the caller's character path).
            None => Arc::new(
                text.chars().enumerate().map(|(i, _)| Shaped { char_index: u16::try_from(i).unwrap_or(u16::MAX), gid: 0, x: 0.0, y: 0.0 }).collect(),
            ),
        }
    }

    /// [`FontSet::shape_run`], `None` when shaping panicked (a malformed font). The shaper's state
    /// is rebuilt afterwards.
    fn try_shape_run(&mut self, text: &str, style: Style, px: f32) -> Option<Arc<Vec<Shaped>>> {
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.shape_run_inner(text, style, px)));
        if r.is_err() {
            log::error!("font: shaping panicked in {}; falling back to per-cell glyphs", self.primary.name);
            self.shape_ctx = ShapeContext::new();
        }
        r.ok()
    }

    fn shape_run_inner(&mut self, text: &str, style: Style, px: f32) -> Arc<Vec<Shaped>> {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (text, style, px.to_bits()).hash(&mut h);
        let key = h.finish();
        if let Some(hit) = self.shape_cache.get(&key) {
            return hit.clone();
        }
        if self.shape_cache.len() > SHAPE_CACHE_MAX {
            self.shape_cache.clear();
        }
        let mut char_at_byte = vec![0u16; text.len() + 1];
        for (ci, (bi, _)) in text.char_indices().enumerate() {
            if let Some(slot) = char_at_byte.get_mut(bi) {
                *slot = u16::try_from(ci).unwrap_or(u16::MAX);
            }
        }
        let primary = &self.primary;
        let builder = self.shape_ctx.builder(primary.font()).size(px).features(&[(b"calt", 1u16), (b"liga", 1u16)]);
        let builder = if style.bold && primary.has_wght { builder.variations(&WGHT_BOLD) } else { builder };
        let mut shaper = builder.build();
        shaper.add_str(text);
        let mut out = Vec::new();
        let mut pen = 0.0f32;
        let mut last_cluster = usize::MAX;
        let mut cluster_pen = 0.0f32;
        shaper.shape_with(|cluster| {
            let start = cluster.source.start as usize;
            if start != last_cluster {
                last_cluster = start;
                cluster_pen = 0.0;
            }
            let char_index = char_at_byte.get(start).copied().unwrap_or(0);
            for g in cluster.glyphs {
                out.push(Shaped { char_index, gid: g.id, x: cluster_pen + g.x, y: g.y });
                cluster_pen += g.advance;
                pen += g.advance;
            }
        });
        self.shaped_runs += 1;
        let out = Arc::new(out);
        self.shape_cache.insert(key, out.clone());
        out
    }

    /// Renders one glyph. CPU only, no I/O.
    pub fn rasterize(&mut self, face_idx: u8, gid: u16, style: Style, px: f32) -> Option<RasterGlyph> {
        self.try_rasterize(face_idx, gid, style, px).ok().flatten()
    }

    /// [`FontSet::rasterize`], `Err` when the rasteriser panicked on a malformed font (the glyph is
    /// then blank). The scaler's state is rebuilt afterwards.
    fn try_rasterize(&mut self, face_idx: u8, gid: u16, style: Style, px: f32) -> Result<Option<RasterGlyph>, ()> {
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.rasterize_inner(face_idx, gid, style, px)));
        if r.is_err() {
            log::error!("font: rasterising glyph {gid} panicked in face {face_idx}; drawing it blank");
            self.scale_ctx = ScaleContext::new();
        }
        r.map_err(|_| ())
    }

    fn rasterize_inner(&mut self, face_idx: u8, gid: u16, style: Style, px: f32) -> Option<RasterGlyph> {
        let face = if face_idx == 0 { &self.primary } else { self.fallbacks.get(usize::from(face_idx) - 1)? };
        let builder = self.scale_ctx.builder(face.font()).size(px).hint(self.coverage.hint);
        let real_bold = style.bold && face.has_wght;
        let builder = if real_bold { builder.variations(&WGHT_BOLD) } else { builder };
        let mut scaler = builder.build();
        let mut render = Render::new(&[Source::ColorOutline(0), Source::ColorBitmap(StrikeWith::BestFit), Source::Outline]);
        render.format(Format::Alpha);
        if style.italic {
            render.transform(Some(Transform::skew(Angle::from_degrees(12.0), Angle::ZERO)));
        }
        let img = render.render(&mut scaler, gid)?;
        let (mut w, h) = (img.placement.width as usize, img.placement.height as usize);
        if w == 0 || h == 0 {
            return None;
        }
        let (rgba, color) = match img.content {
            Content::Mask => {
                // A face without a weight axis gets a synthetic bold: the mask smeared right by
                // a pixel or two (swash's outline embolden distorts thin glyphs such as `i`).
                let smear = if style.bold && !real_bold { ((px / 20.0).round() as usize).max(1) } else { 0 };
                let mut src: Vec<u8> = img.data.iter().take(w * h).copied().collect();
                if src.len() != w * h {
                    return None;
                }
                if self.slashed_zero && face_idx == 0 && gid == self.primary.font().charmap().map('0') {
                    slash(&mut src, w, h, px);
                }
                let ow = w + smear;
                let mut v = Vec::with_capacity(ow * h * 4);
                for y in 0..h {
                    for x in 0..ow {
                        let a = (0..=smear)
                            .filter_map(|d| x.checked_sub(d).filter(|&sx| sx < w).and_then(|sx| src.get(y * w + sx)))
                            .copied()
                            .max()
                            .unwrap_or(0);
                        let a = self.coverage.apply(a);
                        v.extend_from_slice(&[a, a, a, a]);
                    }
                }
                w = ow;
                (v, false)
            }
            Content::Color => {
                let mut v = Vec::with_capacity(w * h * 4);
                for px in img.data.as_chunks::<4>().0.iter().take(w * h) {
                    let c = egui::Color32::from_rgba_unmultiplied(px[0], px[1], px[2], px[3]);
                    v.extend_from_slice(&c.to_array());
                }
                (v, true)
            }
            Content::SubpixelMask => return None,
        };
        if rgba.len() != w * h * 4 {
            return None;
        }
        Some(RasterGlyph { left: img.placement.left, top: img.placement.top, width: w, height: h, rgba, color })
    }

    pub fn face_name(&self, idx: u8) -> &str {
        &self.face(idx).name
    }
}

/// Adds a `/` stroke from the bottom-left to the top-right of a glyph's ink box, antialiased and
/// merged with the outline by `max`. The stroke is at least one pixel wide.
fn slash(mask: &mut [u8], w: usize, h: usize, px: f32) {
    if w < 4 || h < 4 {
        return;
    }
    let thickness = (px / 11.0).max(1.0);
    // Ends sit just inside the outline so the stroke joins it.
    let (x0, y0) = (1.0f32, h as f32 - 1.0);
    let (x1, y1) = (w as f32 - 1.0, 1.0f32);
    let (dx, dy) = (x1 - x0, y1 - y0);
    let len2 = dx * dx + dy * dy;
    for y in 0..h {
        for x in 0..w {
            let (cx, cy) = (x as f32 + 0.5, y as f32 + 0.5);
            let t = (((cx - x0) * dx + (cy - y0) * dy) / len2).clamp(0.0, 1.0);
            let dist = ((cx - (x0 + t * dx)).powi(2) + (cy - (y0 + t * dy)).powi(2)).sqrt();
            let cov = (thickness / 2.0 + 0.5 - dist).clamp(0.0, 1.0);
            if let Some(m) = mask.get_mut(y * w + x) {
                *m = (*m).max((cov * 255.0).round() as u8);
            }
        }
    }
}

#[cfg(all(test, windows))]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn coverage(fonts: &mut FontSet, bold: bool) -> u64 {
        let (face, gid) = fonts.lookup('m').unwrap();
        let g = fonts.rasterize(face, gid, Style { bold, italic: false }, 26.0).unwrap();
        g.rgba.as_chunks::<4>().0.iter().map(|p| u64::from(p[3])).sum()
    }

    #[test]
    fn bold_is_heavier_than_regular() {
        let (primary, _) = default_paths();
        let face = primary.iter().find_map(|p| load_face(p, 0).ok()).unwrap();
        let name = face.name.clone();
        let mut fonts = FontSet::new(face, Vec::new(), 13.0, true);
        let (r, b) = (coverage(&mut fonts, false), coverage(&mut fonts, true));
        eprintln!("{name}: regular {r} bold {b}");
        assert!(b as f64 > r as f64 * 1.15, "bold {b} not heavier than regular {r}");
    }
}

/// How a glyph's coverage becomes the alpha it is drawn with.
///
/// The renderer blends in gamma space, as egui does: alpha `a` puts `bg + a·(fg − bg)` on screen.
/// `hint` snaps outlines to the pixel grid (it thickens stems at small sizes); `curve` reshapes
/// coverage before blending.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Coverage {
    pub hint: bool,
    pub curve: Curve,
}

/// Coverage → alpha, as egui's `FontColorTransferFunction` does for its own text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Curve {
    /// `a = c`: dark text on a light background.
    Linear,
    /// `a = 2c − c²`: light text on a dark background (egui's dark-mode default).
    Lifted,
}

impl Default for Coverage {
    fn default() -> Self {
        Coverage::for_dark_theme(true)
    }
}

impl Coverage {
    /// The spike's setting: hinted, linear.
    pub const SPIKE: Coverage = Coverage { hint: true, curve: Curve::Linear };

    /// Measured against egui's own text in the same font, size and colours (the `text_weight`
    /// test): unhinted, with egui's curve for the theme, the terminal's ink matches the UI's text.
    pub fn for_dark_theme(dark: bool) -> Coverage {
        Coverage { hint: false, curve: if dark { Curve::Lifted } else { Curve::Linear } }
    }

    pub fn apply(self, a: u8) -> u8 {
        match self.curve {
            Curve::Linear => a,
            Curve::Lifted => {
                let c = f32::from(a) / 255.0;
                ((2.0 * c - c * c) * 255.0).round().clamp(0.0, 255.0) as u8
            }
        }
    }
}

#[cfg(test)]
mod fallback_tests {
    use super::*;

    fn arrive(fonts: &mut FontSet) {
        let end = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while !fonts.poll_fallbacks() {
            assert!(fonts.fallbacks_pending(), "the load ended without the faces");
            assert!(std::time::Instant::now() < end, "timed out");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    #[test]
    fn fallbacks_load_on_a_worker_after_the_first_poll_and_are_used_once_they_arrive() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("fallback.ttf");
        std::fs::write(&file, JETBRAINS_MONO).unwrap();
        let mut fonts = FontSet::new(embedded_mono().unwrap(), Vec::new(), 13.0, true);
        fonts.load_fallbacks_later(vec![(file, 0), (dir.path().join("missing.ttf"), 0)]);
        assert!(fonts.fallbacks_pending());
        assert!(!fonts.describe().contains("fallback.ttf"), "nothing is read before the first poll");
        arrive(&mut fonts);
        assert!(!fonts.fallbacks_pending());
        assert!(fonts.describe().contains("fallbacks: fallback.ttf)"), "{}", fonts.describe());
        assert!(!fonts.poll_fallbacks(), "once");
    }

    /// The system fallbacks, where this machine has them: a glyph missing before they arrive is
    /// found after (the lookup cache is dropped).
    #[test]
    fn a_cjk_glyph_missing_before_the_fallbacks_is_found_after() {
        let (_, paths) = default_paths();
        if !paths.iter().any(|(p, _)| p.exists()) {
            eprintln!("no system fallback fonts here");
            return;
        }
        let mut fonts = FontSet::new(embedded_mono().unwrap(), Vec::new(), 13.0, true);
        fonts.load_fallbacks_later(paths);
        let c = '\u{4E2D}';
        assert_eq!(fonts.lookup(c), None);
        arrive(&mut fonts);
        assert!(fonts.lookup(c).is_some_and(|(face, _)| face > 0), "{}", fonts.describe());
    }

    /// What start-up no longer does on the UI thread: reading the system fallbacks.
    #[test]
    #[ignore = "timing, release mode"]
    fn fallback_load_bench() {
        let (_, paths) = default_paths();
        let t = std::time::Instant::now();
        let faces: Vec<Face> = paths.iter().filter_map(|(p, i)| load_face(p, *i).ok()).collect();
        let eager = t.elapsed();
        let bytes: usize = faces.iter().map(|f| f.data.len()).sum();
        let t = std::time::Instant::now();
        let mut fonts = FontSet::new(embedded_mono().unwrap(), Vec::new(), 13.0, true);
        fonts.load_fallbacks_later(paths);
        let _ = fonts.poll_fallbacks();
        let lazy = t.elapsed();
        eprintln!("{} fallbacks, {} MB: read on the main thread {eager:?}; now {lazy:?} there", faces.len(), bytes / 1_000_000);
    }
}
