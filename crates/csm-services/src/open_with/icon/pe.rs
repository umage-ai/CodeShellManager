//! A Windows program's icon from its PE resources, in safe Rust: the DOS and PE headers, the
//! section that holds the resource directory (read alone, capped), then `RT_GROUP_ICON` (14):
//! the first group, which is the icon Explorer shows, and its `RT_ICON` (3) entries. Only the
//! headers and that section are read, so a 200 MB Electron exe costs a few hundred KB.

use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;

use super::{IconImage, MAX_ENTRY_BYTES, decode_entry, u16_at, u32_at};

/// The resource section read is capped at this.
const MAX_RSRC: u32 = 32 * 1024 * 1024;
/// Entries per resource directory, sections, groups and icons per group are capped.
const MAX_DIR_ENTRIES: usize = 4096;
const MAX_SECTIONS: usize = 96;
const MAX_GROUPS: usize = 8;
const MAX_GROUP_ICONS: usize = 64;
const RT_ICON: u32 = 3;
const RT_GROUP_ICON: u32 = 14;

/// The icon of the PE file at `path` (any other file gives `None`).
pub fn from_file(path: &Path, px: u32) -> Option<IconImage> {
    let f = File::open(path).ok()?;
    if !f.metadata().ok()?.is_file() {
        return None;
    }
    from_reader(&mut BufReader::new(f), px)
}

fn read_at<R: Read + Seek>(r: &mut R, off: u64, len: usize) -> Option<Vec<u8>> {
    r.seek(SeekFrom::Start(off)).ok()?;
    let mut v = vec![0; len];
    r.read_exact(&mut v).ok()?;
    Some(v)
}

/// The icon of a PE image read through `r`.
pub fn from_reader<R: Read + Seek>(r: &mut R, px: u32) -> Option<IconImage> {
    let rsrc = Rsrc::read(r)?;
    rsrc.icon(px)
}

/// The resource section's bytes and where they sit in the image.
struct Rsrc {
    data: Vec<u8>,
    /// The section's virtual address (data RVAs are relative to the image).
    va: u32,
    /// The root directory's offset in `data`.
    root: usize,
}

impl Rsrc {
    fn read<R: Read + Seek>(r: &mut R) -> Option<Rsrc> {
        let dos = read_at(r, 0, 64)?;
        if dos.get(..2)? != b"MZ" {
            return None;
        }
        let lfanew = u32_at(&dos, 0x3C)?;
        if lfanew > 16 * 1024 * 1024 {
            return None;
        }
        let coff = read_at(r, u64::from(lfanew), 24)?;
        if coff.get(..4)? != b"PE\0\0" {
            return None;
        }
        let n_sections = usize::from(u16_at(&coff, 6)?);
        let opt_size = usize::from(u16_at(&coff, 20)?);
        if n_sections > MAX_SECTIONS || opt_size > 4096 {
            return None;
        }
        let opt_at = u64::from(lfanew) + 24;
        let opt = read_at(r, opt_at, opt_size)?;
        // PE32 or PE32+: where the data directories start.
        let (count_at, dirs_at) = match u16_at(&opt, 0)? {
            0x10b => (92, 96),
            0x20b => (108, 112),
            _ => return None,
        };
        if u32_at(&opt, count_at)? < 3 {
            return None;
        }
        // Data directory 2 is the resource table.
        let rsrc_rva = u32_at(&opt, dirs_at + 2 * 8)?;
        if rsrc_rva == 0 {
            return None;
        }
        let sections = read_at(r, opt_at + opt_size as u64, n_sections * 40)?;
        for s in sections.chunks_exact(40) {
            let vsize = u32_at(s, 8)?;
            let va = u32_at(s, 12)?;
            let raw_size = u32_at(s, 16)?;
            let raw_at = u32_at(s, 20)?;
            let span = vsize.max(raw_size);
            if rsrc_rva < va || rsrc_rva - va >= span {
                continue;
            }
            let len = raw_size.min(MAX_RSRC);
            let data = read_at(r, u64::from(raw_at), usize::try_from(len).ok()?)?;
            let root = usize::try_from(rsrc_rva - va).ok()?;
            return Some(Rsrc { data, va, root });
        }
        None
    }

    /// A directory's entries: (name or id, target). A name has its high bit set; a target with
    /// its high bit set is a subdirectory, else a data entry (offsets within the section).
    fn entries(&self, dir: usize) -> Option<Vec<(u32, u32)>> {
        let named = usize::from(u16_at(&self.data, dir.checked_add(12)?)?);
        let ids = usize::from(u16_at(&self.data, dir.checked_add(14)?)?);
        let n = named + ids;
        if n > MAX_DIR_ENTRIES {
            return None;
        }
        (0..n)
            .map(|i| {
                let at = dir.checked_add(16 + i * 8)?;
                Some((u32_at(&self.data, at)?, u32_at(&self.data, at + 4)?))
            })
            .collect()
    }

    fn subdir(target: u32) -> Option<usize> {
        (target & 0x8000_0000 != 0).then(|| usize::try_from(target & 0x7FFF_FFFF).ok()).flatten()
    }

    /// The subdirectory for an id in a directory.
    fn find_id(&self, dir: usize, id: u32) -> Option<usize> {
        self.entries(dir)?.into_iter().find(|(name, _)| *name == id).and_then(|(_, t)| Rsrc::subdir(t))
    }

    /// A name directory's first language: its data, capped at [`MAX_ENTRY_BYTES`].
    fn first_language(&self, name_dir: usize) -> Option<&[u8]> {
        let (_, t) = *self.entries(name_dir)?.first()?;
        if t & 0x8000_0000 != 0 {
            return None;
        }
        let entry = usize::try_from(t).ok()?;
        let rva = u32_at(&self.data, entry)?;
        let size = usize::try_from(u32_at(&self.data, entry.checked_add(4)?)?).ok()?;
        if size > MAX_ENTRY_BYTES {
            return None;
        }
        let at = usize::try_from(rva.checked_sub(self.va)?).ok()?;
        self.data.get(at..at.checked_add(size)?)
    }

    fn icon(&self, px: u32) -> Option<IconImage> {
        let groups = self.find_id(self.root, RT_GROUP_ICON)?;
        let icons = self.find_id(self.root, RT_ICON)?;
        for (_, t) in self.entries(groups)?.into_iter().take(MAX_GROUPS) {
            let Some(group) = Rsrc::subdir(t).and_then(|d| self.first_language(d)) else { continue };
            for id in pick(group, px) {
                let img = self.find_id(icons, u32::from(id)).and_then(|d| self.first_language(d)).and_then(decode_entry);
                if img.is_some() {
                    return img;
                }
            }
        }
        None
    }
}

/// A `GRPICONDIR`'s icon ids, best first for `px`: the smallest at or above it, then the
/// larger ones, then the smaller ones from the largest down; more colours first at one size.
fn pick(group: &[u8], px: u32) -> Vec<u16> {
    let Some(count) = u16_at(group, 4) else { return Vec::new() };
    let mut list: Vec<(u32, u16, u16)> = (0..usize::from(count).min(MAX_GROUP_ICONS))
        .filter_map(|i| {
            let e = group.get(6 + i * 14..6 + i * 14 + 14)?;
            let side = match *e.first()? {
                0 => 256,
                w => u32::from(w),
            };
            Some((side, u16_at(e, 6)?, u16_at(e, 12)?))
        })
        .collect();
    list.sort_by_key(|&(side, bits, _)| {
        let rank = if side >= px { (0, side) } else { (1, u32::MAX - side) };
        (rank, u16::MAX - bits)
    });
    list.into_iter().map(|(_, _, id)| id).collect()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::super::tests::{dib32, png_bytes};
    use super::*;
    use crate::open_with::icon::from_pe_bytes;

    /// A minimal PE32+ image whose resource section holds the given icon groups, each a list of
    /// (side, bits, image bytes). Built by hand so no third-party binary is checked in.
    pub fn pe_with_icons(groups: &[Vec<(u8, u16, Vec<u8>)>]) -> Vec<u8> {
        const VA: u32 = 0x1000;
        const RAW: u32 = 0x400;
        // Resource section layout: root dir, the two type dirs, name dirs, language dirs, data
        // entries, then the bytes. Offsets are worked out first, then written.
        let icons: Vec<&(u8, u16, Vec<u8>)> = groups.iter().flatten().collect();
        let n_icons = icons.len();
        let n_groups = groups.len();
        let dir = |n: usize| 16 + 8 * n;
        let root = 0usize;
        let icon_type = root + dir(2);
        let group_type = icon_type + dir(n_icons);
        let mut at = group_type + dir(n_groups);
        let name_dirs: Vec<usize> = (0..n_icons + n_groups)
            .map(|_| {
                let a = at;
                at += dir(1);
                a
            })
            .collect();
        let data_entries: Vec<usize> = (0..n_icons + n_groups)
            .map(|_| {
                let a = at;
                at += 16;
                a
            })
            .collect();
        let mut blobs: Vec<Vec<u8>> = icons.iter().map(|i| i.2.clone()).collect();
        let mut id = 0u16;
        for g in groups {
            let mut b = Vec::new();
            b.extend_from_slice(&0u16.to_le_bytes());
            b.extend_from_slice(&1u16.to_le_bytes());
            b.extend_from_slice(&(g.len() as u16).to_le_bytes());
            for (side, bits, bytes) in g {
                id += 1;
                b.extend_from_slice(&[*side, *side, 0, 0]);
                b.extend_from_slice(&1u16.to_le_bytes());
                b.extend_from_slice(&bits.to_le_bytes());
                b.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
                b.extend_from_slice(&id.to_le_bytes());
            }
            blobs.push(b);
        }
        let mut sec = vec![0u8; at];
        let mut blob_at = Vec::new();
        for b in &blobs {
            blob_at.push(sec.len());
            sec.extend_from_slice(b);
            while !sec.len().is_multiple_of(4) {
                sec.push(0);
            }
        }
        let put16 = |s: &mut Vec<u8>, o: usize, v: u16| s[o..o + 2].copy_from_slice(&v.to_le_bytes());
        let put32 = |s: &mut Vec<u8>, o: usize, v: u32| s[o..o + 4].copy_from_slice(&v.to_le_bytes());
        let write_dir = |s: &mut Vec<u8>, d: usize, items: &[(u32, u32)]| {
            put16(s, d + 14, items.len() as u16);
            for (i, (name, target)) in items.iter().enumerate() {
                put32(s, d + 16 + i * 8, *name);
                put32(s, d + 20 + i * 8, *target);
            }
        };
        let sub = |o: usize| o as u32 | 0x8000_0000;
        write_dir(&mut sec, root, &[(RT_ICON, sub(icon_type)), (RT_GROUP_ICON, sub(group_type))]);
        let icon_items: Vec<(u32, u32)> = (0..n_icons).map(|i| (i as u32 + 1, sub(name_dirs[i]))).collect();
        write_dir(&mut sec, icon_type, &icon_items);
        let group_items: Vec<(u32, u32)> = (0..n_groups).map(|g| (g as u32 + 1, sub(name_dirs[n_icons + g]))).collect();
        write_dir(&mut sec, group_type, &group_items);
        for i in 0..n_icons + n_groups {
            write_dir(&mut sec, name_dirs[i], &[(1033, data_entries[i] as u32)]);
            put32(&mut sec, data_entries[i], VA + blob_at[i] as u32);
            put32(&mut sec, data_entries[i] + 4, blobs[i].len() as u32);
        }

        let mut f = vec![0u8; RAW as usize];
        f[0..2].copy_from_slice(b"MZ");
        f[0x3C..0x40].copy_from_slice(&0x80u32.to_le_bytes());
        f[0x80..0x84].copy_from_slice(b"PE\0\0");
        f[0x84..0x86].copy_from_slice(&0x8664u16.to_le_bytes());
        f[0x86..0x88].copy_from_slice(&1u16.to_le_bytes()); // one section
        let opt_size = 112 + 16 * 8;
        f[0x94..0x96].copy_from_slice(&(opt_size as u16).to_le_bytes());
        let opt = 0x98;
        f[opt..opt + 2].copy_from_slice(&0x20bu16.to_le_bytes());
        f[opt + 108..opt + 112].copy_from_slice(&16u32.to_le_bytes());
        f[opt + 112 + 16..opt + 112 + 20].copy_from_slice(&VA.to_le_bytes());
        f[opt + 112 + 20..opt + 112 + 24].copy_from_slice(&(sec.len() as u32).to_le_bytes());
        let s = opt + opt_size;
        f[s..s + 5].copy_from_slice(b".rsrc");
        f[s + 8..s + 12].copy_from_slice(&(sec.len() as u32).to_le_bytes());
        f[s + 12..s + 16].copy_from_slice(&VA.to_le_bytes());
        f[s + 16..s + 20].copy_from_slice(&(sec.len() as u32).to_le_bytes());
        f[s + 20..s + 24].copy_from_slice(&RAW.to_le_bytes());
        f.extend_from_slice(&sec);
        f
    }

    #[test]
    fn picks_the_png_entry_nearest_above_the_size() {
        let pe = pe_with_icons(&[vec![
            (16, 32, png_bytes(16, 16, [1, 0, 0, 255])),
            (48, 32, png_bytes(48, 48, [2, 0, 0, 255])),
            (32, 32, png_bytes(32, 32, [3, 0, 0, 255])),
            (0, 32, png_bytes(256, 256, [4, 0, 0, 255])),
        ]]);
        let i = from_pe_bytes(&pe, 28).unwrap();
        assert_eq!((i.width, i.rgba[0]), (32, 3));
        assert_eq!(from_pe_bytes(&pe, 32).unwrap().width, 32);
        assert_eq!(from_pe_bytes(&pe, 100).unwrap().width, 256);
        assert_eq!(from_pe_bytes(&pe, 8).unwrap().width, 16);
        // Nothing big enough: the largest.
        let small = pe_with_icons(&[vec![(16, 32, png_bytes(16, 16, [0; 4])), (24, 32, png_bytes(24, 24, [0; 4]))]]);
        assert_eq!(from_pe_bytes(&small, 64).unwrap().width, 24);
    }

    #[test]
    fn decodes_bmp_entries() {
        let pe = pe_with_icons(&[vec![(32, 32, dib32(32, [30, 20, 10, 255]))]]);
        let i = from_pe_bytes(&pe, 32).unwrap();
        assert_eq!((i.width, i.height), (32, 32));
        assert_eq!(&i.rgba[..4], &[10, 20, 30, 255]);
    }

    #[test]
    fn the_first_group_is_the_icon_and_a_broken_entry_falls_through() {
        let pe = pe_with_icons(&[vec![(32, 32, b"broken".to_vec()), (16, 32, dib32(16, [0, 0, 7, 255]))], vec![(32, 32, dib32(32, [0, 0, 9, 255]))]]);
        let i = from_pe_bytes(&pe, 32).unwrap();
        assert_eq!((i.width, i.rgba[0]), (16, 7));
    }

    #[test]
    fn no_icon_group_gives_none() {
        assert!(from_pe_bytes(&pe_with_icons(&[]), 32).is_none());
        assert!(from_pe_bytes(&pe_with_icons(&[vec![]]), 32).is_none());
    }

    #[test]
    fn garbage_and_truncated_files_give_none() {
        assert!(from_pe_bytes(&[], 32).is_none());
        assert!(from_pe_bytes(b"MZ", 32).is_none());
        assert!(from_pe_bytes(&[0xFF; 4096], 32).is_none());
        let pe = pe_with_icons(&[vec![(32, 32, dib32(32, [1, 2, 3, 255]))]]);
        for cut in (0..pe.len()).step_by(97) {
            assert!(from_pe_bytes(&pe[..cut], 32).is_none(), "cut at {cut}");
        }
        // Every single byte flipped: no panic, whatever comes out.
        for i in 0..pe.len().min(2048) {
            let mut bad = pe.clone();
            bad[i] ^= 0xFF;
            let _ = from_pe_bytes(&bad, 32);
        }
        // A directory claiming 65535 entries, and a section pointing past the file.
        let mut bad = pe.clone();
        bad[0x400 + 14..0x400 + 16].copy_from_slice(&u16::MAX.to_le_bytes());
        assert!(from_pe_bytes(&bad, 32).is_none());
    }

    #[test]
    fn a_missing_or_non_pe_file_gives_none() {
        assert!(from_file(Path::new("Z:/no/such/program.exe"), 32).is_none());
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("code.cmd");
        std::fs::write(&p, "@echo off\r\n").unwrap();
        assert!(from_file(&p, 32).is_none());
        assert!(from_file(dir.path(), 32).is_none());
        let exe = dir.path().join("x.exe");
        std::fs::write(&exe, pe_with_icons(&[vec![(16, 32, dib32(16, [0; 4]))]])).unwrap();
        assert_eq!(from_file(&exe, 16).unwrap().width, 16);
    }
}
