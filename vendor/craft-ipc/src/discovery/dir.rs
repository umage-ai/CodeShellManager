//! Per-user runtime directory. Hand-rolled environment lookups. No `dirs` crate.

use std::path::{Path, PathBuf};

use crate::error::LinkError;

/// The directory that holds instance records, locks, and socket files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeDir {
    path: PathBuf,
}

impl RuntimeDir {
    /// Resolve the directory for this process and create it when it is missing.
    pub fn resolve() -> Result<Self, LinkError> {
        Self::from_resolved_path(runtime_path()?)
    }

    fn from_resolved_path(path: PathBuf) -> Result<Self, LinkError> {
        // LOCALAPPDATA exists on a fresh Windows install, but its Craft namespace does not.
        // Create and validate that single namespace first; do not recursively follow arbitrary
        // missing ancestors. RuntimeDir::at keeps its existing caller-provided-path contract.
        #[cfg(windows)]
        if let Some(parent) = path.parent() {
            // CSM_PATCH (SEC-64): a namespace folder this call creates gets an owner-only ACL.
            let fresh = !parent.exists();
            ensure_private_dir(parent)?;
            if fresh {
                restrict_to_current_user(parent);
            }
        }
        Self::at(path)
    }

    /// CSM_PATCH (runtime-dir probe): [`Self::resolve`], then the other directory this user's
    /// apps may publish in, when it exists and passes the same checks. The directory depends on
    /// `$XDG_RUNTIME_DIR` (Linux) or `$TMPDIR` (macOS), which a client started by sudo, cron or
    /// some ssh sessions lacks while the desktop app has it (or the other way round); a client
    /// that scans only its own directory reports a running app as not running.
    pub fn resolve_all() -> Result<Vec<Self>, LinkError> {
        let main = Self::resolve()?;
        #[cfg(unix)]
        let other = other_runtime_path().filter(|o| *o != main.path && o.is_dir()).and_then(|o| Self::at(o).ok());
        #[cfg(not(unix))]
        let other = None;
        Ok(std::iter::once(main).chain(other).collect())
    }

    /// Use `path` as the runtime directory. Tests use this so they do not touch
    /// the real `$XDG_RUNTIME_DIR/craft`.
    pub fn at(path: impl Into<PathBuf>) -> Result<Self, LinkError> {
        let path = path.into();
        ensure_private_dir(&path)?;
        Ok(Self { path })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn record_file(&self, app: &str, pid: u32) -> PathBuf {
        self.path.join(format!("{app}-{pid}.json"))
    }

    pub fn lock_file(&self, app: &str, pid: u32) -> PathBuf {
        self.path.join(format!("{app}-{pid}.lock"))
    }

    pub fn socket_file(&self, app: &str, pid: u32) -> PathBuf {
        self.path.join(format!("{app}-{pid}.sock"))
    }

    /// Unix socket endpoint. The path must fit the instance-record limit of 100 bytes.
    pub fn unix_endpoint(&self, app: &str, pid: u32) -> Result<super::Endpoint, LinkError> {
        let path = self.socket_file(app, pid);
        let text = path.to_str().ok_or_else(|| LinkError::Invalid("socket path is not utf-8".into()))?.to_string();
        if text.len() > 100 {
            return Err(LinkError::Invalid(format!("socket path is {} bytes, the record allows 100", text.len())));
        }
        Ok(super::Endpoint::Unix { path: text })
    }
}

/// Set `path` to `mode` (for example `0o600`) and refuse a different result.
/// Unix socket mode cannot be set through `ListenerOptions::set_mode` (it is
/// `pub(crate)` in interprocess 2.4.4). Call this after the socket file exists.
#[cfg(unix)]
pub fn enforce_mode(path: &Path, mode: u32) -> Result<(), LinkError> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))?;
    let got = std::fs::symlink_metadata(path)?.mode() & 0o777;
    if got != mode {
        return Err(LinkError::Refused { path: path.display().to_string(), reason: format!("mode is {got:o}, want {mode:o}") });
    }
    Ok(())
}

#[cfg(unix)]
pub(crate) fn current_euid() -> Result<u32, LinkError> {
    #[cfg(target_os = "linux")]
    {
        let text = std::fs::read_to_string("/proc/self/status")?;
        for line in text.lines() {
            let Some(rest) = line.strip_prefix("Uid:") else { continue };
            let mut fields = rest.split_whitespace();
            let _real = fields.next();
            let Some(eff) = fields.next() else {
                return Err(LinkError::Io("Uid line is short".into()));
            };
            return eff.parse().map_err(LinkError::io);
        }
        Err(LinkError::Io("no Uid line in /proc/self/status".into()))
    }
    #[cfg(all(unix, not(target_os = "linux")))]
    {
        probe_euid(&std::env::temp_dir())
    }
}

/// The effective uid, read from the owner of a file this process creates in `dir`. The std library
/// has no safe call for the euid and this crate forbids `unsafe`. The file has a random name and is
/// made with `create_new`, which fails on an existing path (a planted file or symlink) instead of
/// opening it, so the probe only ever touches a file it made. The file is removed before the
/// function returns.
#[cfg(any(all(unix, not(target_os = "linux")), all(test, unix)))]
fn probe_euid(dir: &Path) -> Result<u32, LinkError> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let mut rand = [0u8; 8];
    getrandom::getrandom(&mut rand).map_err(LinkError::io)?;
    let path = dir.join(format!(".craft-uid-{}-{}", std::process::id(), crate::auth::encode_hex(&rand)));
    let file = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&path)?;
    let uid = file.metadata().map(|meta| meta.uid());
    drop(file);
    let _ = std::fs::remove_file(&path);
    Ok(uid?)
}

/// CSM_PATCH (runtime-dir probe): the directory [`runtime_path`] would pick with the variable
/// (`$XDG_RUNTIME_DIR`, `$TMPDIR`) the other way round.
#[cfg(unix)]
fn other_runtime_path() -> Option<PathBuf> {
    let euid = current_euid().ok()?;
    #[cfg(target_os = "linux")]
    {
        let var = std::env::var_os("XDG_RUNTIME_DIR");
        // systemd-logind's per-user directory, which a desktop session's XDG_RUNTIME_DIR names.
        alternate_runtime_path(var.as_deref(), euid, || Some(PathBuf::from(format!("/run/user/{euid}"))))
    }
    #[cfg(target_os = "macos")]
    {
        let var = std::env::var_os("TMPDIR");
        alternate_runtime_path(var.as_deref(), euid, darwin_user_temp_dir)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = euid;
        None
    }
}

/// CSM_PATCH (runtime-dir probe). With the variable set (absolute, not empty), the fallback
/// `/tmp/craft-<euid>`; without it, `<user_dir>/craft`, where `user_dir` is the per-user
/// directory the variable names in a desktop session. (`has_root` is `is_absolute` on Unix.)
#[cfg(any(unix, test))]
fn alternate_runtime_path(var: Option<&std::ffi::OsStr>, euid: u32, user_dir: impl FnOnce() -> Option<PathBuf>) -> Option<PathBuf> {
    let set = var.is_some_and(|v| !v.is_empty() && Path::new(v).has_root());
    if set { Some(PathBuf::from(format!("/tmp/craft-{euid}"))) } else { user_dir().filter(|d| d.has_root()).map(|d| d.join("craft")) }
}

/// CSM_PATCH (runtime-dir probe). macOS: the per-user temporary directory (`$TMPDIR` of a login
/// session), from `/usr/bin/getconf DARWIN_USER_TEMP_DIR` (by its full path, no shell).
#[cfg(target_os = "macos")]
fn darwin_user_temp_dir() -> Option<PathBuf> {
    let out = std::process::Command::new("/usr/bin/getconf")
        .arg("DARWIN_USER_TEMP_DIR")
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    let text = String::from_utf8(out.stdout).ok()?;
    let dir = text.trim();
    (out.status.success() && !dir.is_empty()).then(|| PathBuf::from(dir))
}

fn runtime_path() -> Result<PathBuf, LinkError> {
    #[cfg(target_os = "linux")]
    {
        let xdg = std::env::var_os("XDG_RUNTIME_DIR");
        Ok(linux_runtime_path(xdg.as_deref(), current_euid()?))
    }
    #[cfg(target_os = "macos")]
    {
        let tmpdir = std::env::var_os("TMPDIR");
        Ok(macos_runtime_path(tmpdir.as_deref(), current_euid()?))
    }
    #[cfg(windows)]
    {
        let value = std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty());
        let Some(value) = value else {
            return Err(LinkError::Refused { path: "%LOCALAPPDATA%".into(), reason: "LOCALAPPDATA is unset".into() });
        };
        let base = PathBuf::from(value);
        if !base.is_absolute() {
            return Err(LinkError::Refused { path: base.display().to_string(), reason: "LOCALAPPDATA is not absolute".into() });
        }
        Ok(base.join("Craft").join("run"))
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    {
        Err(LinkError::Refused { path: String::new(), reason: "no runtime directory for this platform".into() })
    }
}

#[cfg(target_os = "linux")]
fn linux_runtime_path(xdg: Option<&std::ffi::OsStr>, euid: u32) -> PathBuf {
    if let Some(xdg) = xdg {
        let path = PathBuf::from(xdg);
        if !xdg.is_empty() && path.is_absolute() {
            return path.join("craft");
        }
    }
    PathBuf::from(format!("/tmp/craft-{euid}"))
}

/// `$TMPDIR/craft` when `TMPDIR` is absolute. Otherwise `/tmp/craft-<euid>`, because a shared
/// `/tmp/craft` belongs to the first user who creates it and refuses everyone else.
#[cfg(any(target_os = "macos", all(test, unix)))]
fn macos_runtime_path(tmpdir: Option<&std::ffi::OsStr>, euid: u32) -> PathBuf {
    if let Some(tmpdir) = tmpdir {
        let path = PathBuf::from(tmpdir);
        if !tmpdir.is_empty() && path.is_absolute() {
            return path.join("craft");
        }
    }
    PathBuf::from(format!("/tmp/craft-{euid}"))
}

/// CSM_PATCH (SEC-64). Replaces the inherited permissions of `dir` with one entry for the user
/// this process runs as, so the discovery records (which carry the session token) do not depend on
/// where `%LOCALAPPDATA%` points. Best effort: the programs are named by their System32 path (never
/// found through `PATH`), no shell is used, and any failure leaves the inherited permissions.
#[cfg(windows)]
fn restrict_to_current_user(dir: &Path) {
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let Some(root) = std::env::var_os("SystemRoot").filter(|r| !r.is_empty()) else { return };
    let system32 = PathBuf::from(root).join("System32");
    let Ok(out) = Command::new(system32.join("whoami.exe"))
        .args(["/user", "/fo", "csv", "/nh"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .output()
    else {
        return;
    };
    if !out.status.success() {
        return;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let Some(sid) = text.lines().map(str::trim).find(|l| !l.is_empty()).and_then(|l| l.rsplit(',').next()).map(|s| s.trim().trim_matches('"')) else {
        return;
    };
    let ok = sid.strip_prefix("S-1-").is_some_and(|r| !r.is_empty() && r.len() < 180 && r.chars().all(|c| c.is_ascii_digit() || c == '-'));
    if !ok {
        return;
    }
    let mut grant = std::ffi::OsString::from("*");
    grant.push(sid);
    grant.push(":(OI)(CI)F");
    let _ = Command::new(system32.join("icacls.exe"))
        .arg(dir)
        .args(["/inheritance:r", "/grant:r"])
        .arg(grant)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .status();
}

pub(crate) fn ensure_private_dir(path: &Path) -> Result<(), LinkError> {
    if is_symlink(path) {
        return Err(LinkError::Refused { path: path.display().to_string(), reason: "runtime directory is a symlink".into() });
    }
    let created = match create_dir(path) {
        Ok(()) => true,
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => false,
        Err(err) => return Err(LinkError::io(err)),
    };
    if is_symlink(path) {
        return Err(LinkError::Refused { path: path.display().to_string(), reason: "runtime directory is a symlink".into() });
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if created {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))?;
        }
        verify_unix_dir(path)?;
    }
    #[cfg(not(unix))]
    {
        let _ = created;
        let meta = std::fs::metadata(path)?;
        if !meta.is_dir() {
            return Err(LinkError::Refused { path: path.display().to_string(), reason: "not a directory".into() });
        }
    }
    Ok(())
}

fn create_dir(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new().mode(0o700).create(path)
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir(path)
    }
}

fn is_symlink(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_symlink())
}

#[cfg(unix)]
fn verify_unix_dir(path: &Path) -> Result<(), LinkError> {
    use std::os::unix::fs::MetadataExt;
    let meta = std::fs::symlink_metadata(path)?;
    if !meta.is_dir() {
        return Err(LinkError::Refused { path: path.display().to_string(), reason: "not a directory".into() });
    }
    let uid = current_euid()?;
    if meta.uid() != uid {
        return Err(LinkError::Refused { path: path.display().to_string(), reason: format!("owner is {}, euid is {uid}", meta.uid()) });
    }
    let mode = meta.mode() & 0o777;
    if mode != 0o700 {
        return Err(LinkError::Refused { path: path.display().to_string(), reason: format!("mode is {mode:o}, want 700") });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(label: &str) -> PathBuf {
        let mut bytes = [0u8; 4];
        getrandom::getrandom(&mut bytes).unwrap();
        let path = std::env::temp_dir().join(format!("cl-{label}-{}", crate::auth::encode_hex(&bytes)));
        let _ = std::fs::remove_dir_all(&path);
        path
    }

    #[test]
    fn creates_0700_and_refuses_a_loose_dir() {
        let path = scratch("dir");
        let dir = RuntimeDir::at(&path).unwrap();
        assert_eq!(dir.path(), path.as_path());
        #[cfg(unix)]
        {
            use std::os::unix::fs::{MetadataExt, PermissionsExt};
            assert_eq!(std::fs::symlink_metadata(&path).unwrap().mode() & 0o777, 0o700);
            let loose = scratch("loose");
            std::fs::create_dir(&loose).unwrap();
            std::fs::set_permissions(&loose, std::fs::Permissions::from_mode(0o755)).unwrap();
            let err = RuntimeDir::at(&loose).unwrap_err();
            assert!(matches!(err, LinkError::Refused { .. }), "{err}");
            let _ = std::fs::remove_dir_all(&loose);
        }
        let _ = std::fs::remove_dir_all(&path);
    }

    #[cfg(unix)]
    #[test]
    fn refuses_a_symlink() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let real = scratch("real");
        std::fs::create_dir(&real).unwrap();
        std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o700)).unwrap();
        let link = scratch("link");
        symlink(&real, &link).unwrap();
        assert!(RuntimeDir::at(&link).is_err());
        let _ = std::fs::remove_file(&link);
        let _ = std::fs::remove_dir_all(&real);
    }

    #[test]
    fn the_other_runtime_dir_is_the_fallback_or_the_session_dir() {
        use std::ffi::OsStr;
        let session = || Some(PathBuf::from("/run/user/1000"));
        // Variable set: the client also looks where a process without it publishes.
        assert_eq!(alternate_runtime_path(Some(OsStr::new("/run/user/1000")), 1000, session), Some(PathBuf::from("/tmp/craft-1000")));
        // Variable missing, empty or relative: the session directory.
        for var in [None, Some(OsStr::new("")), Some(OsStr::new("rel"))] {
            assert_eq!(alternate_runtime_path(var, 1000, session), Some(PathBuf::from("/run/user/1000").join("craft")), "{var:?}");
        }
        assert_eq!(alternate_runtime_path(None, 1000, || None), None);
        assert_eq!(alternate_runtime_path(None, 1000, || Some(PathBuf::from("rel"))), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn xdg_fallback_is_pure() {
        assert_eq!(linux_runtime_path(Some(std::ffi::OsStr::new("/run/user/1000")), 5), PathBuf::from("/run/user/1000/craft"));
        assert_eq!(linux_runtime_path(Some(std::ffi::OsStr::new("")), 5), PathBuf::from("/tmp/craft-5"));
        assert_eq!(linux_runtime_path(Some(std::ffi::OsStr::new("relative")), 5), PathBuf::from("/tmp/craft-5"));
        assert_eq!(linux_runtime_path(None, 9), PathBuf::from("/tmp/craft-9"));
    }

    #[cfg(unix)]
    #[test]
    fn macos_fallback_is_per_user() {
        use std::ffi::OsStr;
        assert_eq!(macos_runtime_path(Some(OsStr::new("/var/folders/ab/T")), 5), PathBuf::from("/var/folders/ab/T/craft"));
        assert_eq!(macos_runtime_path(Some(OsStr::new("")), 5), PathBuf::from("/tmp/craft-5"));
        assert_eq!(macos_runtime_path(Some(OsStr::new("relative")), 5), PathBuf::from("/tmp/craft-5"));
        assert_eq!(macos_runtime_path(None, 9), PathBuf::from("/tmp/craft-9"));
        assert_ne!(macos_runtime_path(None, 5), macos_runtime_path(None, 6));
    }

    #[cfg(unix)]
    #[test]
    fn the_uid_probe_leaves_a_planted_file_alone_and_cleans_up() {
        use std::os::unix::fs::symlink;
        let dir = scratch("probe");
        std::fs::create_dir_all(&dir).unwrap();
        // The names the probe used to pick: a planted file and a planted symlink must not be opened.
        let planted = dir.join(format!(".craft-uid-{}", std::process::id()));
        std::fs::write(&planted, b"keep me").unwrap();
        let victim = dir.join("victim");
        std::fs::write(&victim, b"keep me too").unwrap();
        let link = dir.join(format!(".craft-uid-{}-0000000000000000", std::process::id()));
        symlink(&victim, &link).unwrap();
        let uid = probe_euid(&dir).unwrap();
        assert_eq!(uid, current_euid().unwrap());
        assert_eq!(std::fs::read(&planted).unwrap(), b"keep me");
        assert_eq!(std::fs::read(&victim).unwrap(), b"keep me too");
        let mut names: Vec<String> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        names.sort();
        assert_eq!(names.len(), 3, "the probe file is gone: {names:?}");
        // Two probes do not collide.
        assert_eq!(probe_euid(&dir).unwrap(), uid);
        // A directory that cannot be written is an error, not a guess.
        assert!(probe_euid(&dir.join("missing")).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn a_fresh_windows_runtime_creates_its_namespace() {
        let base = scratch("fresh-runtime");
        std::fs::create_dir_all(&base).unwrap();
        let path = base.join("Craft").join("run");
        let dir = RuntimeDir::from_resolved_path(path.clone()).unwrap();
        assert_eq!(dir.path(), path);
        assert!(base.join("Craft").is_dir());
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn resolve_points_at_a_private_craft_dir() {
        let dir = RuntimeDir::resolve().unwrap();
        #[cfg(windows)]
        assert!(dir.path().ends_with(Path::new("Craft").join("run")), "{}", dir.path().display());
        #[cfg(unix)]
        assert!(dir.path().ends_with("craft") || dir.path().ends_with(format!("craft-{}", current_euid().unwrap())), "{}", dir.path().display());
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            assert_eq!(std::fs::symlink_metadata(dir.path()).unwrap().mode() & 0o777, 0o700);
        }
    }
}
