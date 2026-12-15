//! The Open with programs' own icons, as textures: the pane header's editor button shows the
//! default editor's icon instead of `{ }`.
//!
//! Read from the installed program ([`csm_services::open_with::icon`]), never bundled. The read
//! runs on a worker thread, one per program and size; until it answers, or when the program has
//! no icon (a `.cmd`, an unreadable file, macOS for now), [`texture`] gives `None` and the
//! caller draws its glyph. Answers are kept per program path and pixel size for the run, so a
//! changed path or a new display scale reads again and nothing else does.

use std::collections::HashMap;
use std::path::Path;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};

use csm_services::open_with::icon::{self, IconImage};
use egui::{ColorImage, Context, Id, TextureHandle, TextureOptions};

/// Reads one program's icon at a pixel size (blocking; runs on a worker).
pub type Loader = Arc<dyn Fn(&Path, u32) -> Option<IconImage> + Send + Sync>;

enum Slot {
    Loading,
    Ready(TextureHandle),
    Missing,
}

type Key = (String, u32);

struct Cache {
    slots: HashMap<Key, Slot>,
    tx: Sender<(Key, Option<IconImage>)>,
    rx: Receiver<(Key, Option<IconImage>)>,
    loader: Loader,
}

impl Default for Cache {
    fn default() -> Self {
        let (tx, rx) = channel();
        Cache { slots: HashMap::new(), tx, rx, loader: Arc::new(icon::load) }
    }
}

impl Cache {
    /// Turns finished reads into textures (never waits).
    fn drain(&mut self, ctx: &Context) {
        while let Ok((key, img)) = self.rx.try_recv() {
            let slot = match img {
                Some(i) => {
                    let size = [i.width as usize, i.height as usize];
                    let image = ColorImage::from_rgba_unmultiplied(size, &i.rgba);
                    Slot::Ready(ctx.load_texture(format!("csm-exe-icon:{}@{}", key.0, key.1), image, TextureOptions::LINEAR))
                }
                None => Slot::Missing,
            };
            self.slots.insert(key, slot);
        }
    }
}

fn cache(ctx: &Context) -> Arc<Mutex<Cache>> {
    ctx.data_mut(|d| d.get_temp_mut_or_insert_with(Id::unique("csm-exe-icons"), || Arc::new(Mutex::new(Cache::default()))).clone())
}

/// The pixel size to read for an icon drawn `side` points square.
pub fn pixels(ctx: &Context, side: f32) -> u32 {
    ((side * ctx.pixels_per_point()).ceil() as u32).clamp(8, icon::MAX_SIDE)
}

/// The icon of the program at `exe` for drawing `side` points square, once it has been read;
/// `None` while it is being read, when it has none, or for an empty path. The first ask starts
/// the read on a worker, which repaints when done.
pub fn texture(ctx: &Context, exe: &str, side: f32) -> Option<TextureHandle> {
    if exe.trim().is_empty() {
        return None;
    }
    let key = (exe.to_owned(), pixels(ctx, side));
    let cache = cache(ctx);
    // Only the UI thread takes this lock (workers answer over the channel): it never waits.
    let mut c = cache.lock().ok()?;
    c.drain(ctx);
    match c.slots.get(&key) {
        Some(Slot::Ready(t)) => return Some(t.clone()),
        Some(Slot::Loading | Slot::Missing) => return None,
        None => {}
    }
    c.slots.insert(key.clone(), Slot::Loading);
    let (tx, loader, ctx2) = (c.tx.clone(), c.loader.clone(), ctx.clone());
    let spawned = std::thread::Builder::new().name("csm-exe-icon".into()).spawn(move || {
        let img = loader(Path::new(&key.0), key.1);
        let _ = tx.send((key, img));
        ctx2.request_repaint();
    });
    if spawned.is_err() {
        log::warn!("could not start the icon reader for {exe}");
    }
    None
}

/// Replaces how icons are read and forgets those read so far (tests: a fake icon, no disk).
pub fn set_loader(ctx: &Context, loader: Loader) {
    let cache = cache(ctx);
    if let Ok(mut c) = cache.lock() {
        let (tx, rx) = channel();
        *c = Cache { slots: HashMap::new(), tx, rx, loader };
    }
}

/// Whether the icon of `exe` has been read and has an image (tests).
pub fn is_ready(ctx: &Context, exe: &str, side: f32) -> bool {
    let key = (exe.to_owned(), pixels(ctx, side));
    let cache = cache(ctx);
    let Ok(mut c) = cache.lock() else { return false };
    c.drain(ctx);
    matches!(c.slots.get(&key), Some(Slot::Ready(_)))
}
