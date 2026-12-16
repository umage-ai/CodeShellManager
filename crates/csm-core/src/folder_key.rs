//! One key per folder, for comparing working folders as text: trailing separators dropped; on
//! Windows also `/` read as `\` and case ignored (NTFS folders are case-insensitive, and git
//! prints forward slashes). On Linux and macOS a folder's case and a `\` in its name are kept:
//! `~/Src` and `~/src` are two folders on a case-sensitive file system.

/// The comparison key of `folder` on this system ([`folder_key_on`] with `cfg!(windows)`).
#[must_use]
pub fn folder_key(folder: &str) -> String {
    folder_key_on(folder, cfg!(windows))
}

/// The comparison key of `folder`, Windows rules when `windows`.
#[must_use]
pub fn folder_key_on(folder: &str, windows: bool) -> String {
    let f = folder.trim();
    if windows {
        f.trim_end_matches(['\\', '/']).replace('/', "\\").to_lowercase()
    } else {
        // `/` alone is the root, not an empty key.
        let t = f.trim_end_matches('/');
        if t.is_empty() && f.starts_with('/') { "/".to_owned() } else { t.to_owned() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_ignores_case_and_slash_direction() {
        assert_eq!(folder_key_on("C:/Src/App/", true), folder_key_on("c:\\src\\app", true));
        assert_eq!(folder_key_on(" C:\\Src\\ ", true), "c:\\src");
    }

    #[test]
    fn unix_keeps_case_and_backslashes() {
        assert_ne!(folder_key_on("/home/a/Src", false), folder_key_on("/home/a/src", false));
        assert_eq!(folder_key_on("/home/a/src/", false), "/home/a/src");
        assert_eq!(folder_key_on("/home/a/odd\\name", false), "/home/a/odd\\name");
        assert_eq!(folder_key_on("/", false), "/");
        assert_eq!(folder_key_on("", false), "");
    }
}
