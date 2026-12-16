//! The app's data on disk is the person's own (SEC-86): every terminal's output is in the index,
//! the sessions and their commands in `state.json`. On Unix the data folders are made 0700 and the
//! files the app writes 0600, whatever the umask, so another account on a shared machine cannot
//! read them through a 0755 home folder. On Windows the folders inherit the per-user permissions
//! of the profile, and nothing here changes them.

use std::path::Path;

/// Creates `dir` and its missing parents; on Unix each folder it makes is 0700. An existing
/// folder is left as it is (see [`tighten_dir`]).
pub fn create_private_dir(dir: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(dir)
    }
}

/// Makes `options` create files only this user can read (0600 on Unix). Applies to files it
/// creates; an existing file keeps its mode.
pub fn private_file(options: &mut std::fs::OpenOptions) -> &mut std::fs::OpenOptions {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options
}

/// On Unix, limits an existing data folder to this user (0700) when it is a plain folder this
/// user owns and others may read or enter it. A link, a folder of another account or one already
/// private is left alone. `Ok(true)` when the mode was changed. Does nothing on Windows.
pub fn tighten_dir(dir: &Path) -> std::io::Result<bool> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let meta = std::fs::symlink_metadata(dir)?;
        if !meta.is_dir() || meta.permissions().mode() & 0o077 == 0 {
            return Ok(false);
        }
        if meta.uid() != my_uid(dir)? {
            return Ok(false);
        }
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
        Ok(true)
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
        Ok(false)
    }
}

/// The uid this process creates files as, read from a file made (and removed) in `dir`: no
/// `unsafe` call to `geteuid` is needed.
#[cfg(unix)]
fn my_uid(dir: &Path) -> std::io::Result<u32> {
    use std::os::unix::fs::MetadataExt;
    let probe = dir.join(format!(".owner-probe-{}", std::process::id()));
    let made = private_file(std::fs::OpenOptions::new().write(true).create_new(true)).open(&probe);
    let uid = made.and_then(|f| f.metadata()).map(|m| m.uid());
    let _ = std::fs::remove_file(&probe);
    uid
}

/// [`create_private_dir`] then [`tighten_dir`] for each of the app's data roots, at start-up.
/// One line per change or problem, for the log. Never fails.
pub fn secure_roots(roots: &[&Path]) -> Vec<String> {
    let mut report = Vec::new();
    for dir in roots {
        if let Err(e) = create_private_dir(dir) {
            report.push(format!("could not create {}: {e}", dir.display()));
            continue;
        }
        match tighten_dir(dir) {
            Ok(true) => report.push(format!("{} was readable by other accounts; limited to this one (0700)", dir.display())),
            Ok(false) => {}
            Err(e) => report.push(format!("could not limit {} to this account: {e}", dir.display())),
        }
    }
    report
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folders_are_made_and_files_open() {
        let t = tempfile::tempdir().unwrap();
        let dir = t.path().join("a").join("b");
        assert!(secure_roots(&[&dir]).is_empty());
        assert!(dir.is_dir());
        let f = dir.join("x");
        private_file(std::fs::OpenOptions::new().write(true).create(true)).open(&f).unwrap();
        assert!(f.is_file());
        assert!(!tighten_dir(&dir).unwrap(), "already private, or Windows");
    }

    #[cfg(unix)]
    #[test]
    fn unix_data_is_private_whatever_the_umask() {
        use std::os::unix::fs::PermissionsExt;
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        let t = tempfile::tempdir().unwrap();
        let dir = t.path().join("made");
        create_private_dir(&dir).unwrap();
        assert_eq!(mode(&dir), 0o700);
        let f = dir.join("state.json");
        private_file(std::fs::OpenOptions::new().write(true).create(true)).open(&f).unwrap();
        assert_eq!(mode(&f), 0o600);
        // An existing 0755 root of ours is tightened at start; no probe file is left behind.
        let old = t.path().join("old");
        std::fs::create_dir(&old).unwrap();
        std::fs::set_permissions(&old, std::fs::Permissions::from_mode(0o755)).unwrap();
        let report = secure_roots(&[&old]);
        assert_eq!(report.len(), 1, "{report:?}");
        assert_eq!(mode(&old), 0o700);
        assert_eq!(std::fs::read_dir(&old).unwrap().count(), 0);
        // A link is never followed or changed.
        let link = t.path().join("link");
        std::os::unix::fs::symlink(&old, &link).unwrap();
        std::fs::set_permissions(&old, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(!tighten_dir(&link).unwrap());
        assert_eq!(mode(&old), 0o755);
    }
}
