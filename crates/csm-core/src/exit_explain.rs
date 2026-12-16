//! Why a session's process ended right after it started, in words a person can act on.
//!
//! An SSH session whose remote folder is missing runs `cd '<folder>' && bash`; the `cd` fails, the
//! remote shell exits 1, ssh passes that on, and all the pane used to say was "the process
//! exited". [`explain`] reads the exit code and the last lines of output and names the likely
//! cause: the remote folder, a command that isn't there, or the ssh connection itself (exit 255).
//!
//! Pure: the engine reads the terminal on a worker and calls this. The output is untrusted text
//! from a process (a remote host, even): it is only searched, never echoed, so a hostile host
//! can't put words in the explanation.

use serde::Serialize;

/// A process that ends within this long of starting "failed at once" (ms).
pub const QUICK_EXIT_MS: i64 = 10_000;

/// Lines from the end of the output that are searched.
const TAIL_LINES: usize = 40;

/// Where the session runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    Local,
    Wsl,
    Ssh,
}

/// The cause [`explain`] matched.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Cause {
    /// `cd: …: No such file or directory`: the remote folder isn't there.
    RemoteFolderMissing,
    /// The start command doesn't exist where it runs.
    CommandNotFound,
    /// ssh: the login was refused (`Permission denied`).
    PermissionDenied,
    /// ssh: the key file named with `-i` can't be read.
    KeyFileUnreadable,
    /// ssh: nothing accepts connections at that host and port.
    ConnectionRefused,
    /// ssh: the host name does not resolve.
    UnknownHost,
    /// ssh: the host key is unknown or changed.
    HostKey,
    /// ssh: the host can't be reached (timed out, no route).
    Unreachable,
    /// ssh exited 255 for a reason not listed above.
    SshFailed,
    /// Nothing more specific than the exit code.
    Other,
}

/// What a quick, failed exit means.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Explanation {
    pub code: i32,
    pub cause: Cause,
    /// One sentence: what ended, with the code (`ssh exited with code 255 2 s after it started.`).
    pub summary: String,
    /// What to do about it, when the cause is known.
    pub hint: Option<String>,
}

/// Explains a process that exited with `code` after running `ran_ms`. `None` for a clean exit
/// (0), an unknown code, or one that ran longer than [`QUICK_EXIT_MS`]: those ended for reasons
/// of their own (the person typed `exit`, the program finished).
///
/// `output` is the end of what the session printed; `command` is its start command (for the
/// "not found" hint).
pub fn explain(place: Place, code: Option<i32>, ran_ms: i64, output: &str, command: &str) -> Option<Explanation> {
    let code = code.filter(|c| *c != 0)?;
    if !(0..=QUICK_EXIT_MS).contains(&ran_ms) {
        return None;
    }
    let lines: Vec<String> = {
        let all: Vec<&str> = output.lines().collect();
        let from = all.len().saturating_sub(TAIL_LINES);
        all.get(from..).unwrap_or_default().iter().map(|l| l.to_lowercase()).collect()
    };
    let any = |needles: &[&str]| lines.iter().any(|l| needles.iter().any(|n| l.contains(n)));
    let program = program_name(command);
    let secs = (ran_ms + 500) / 1000;
    let after = if ran_ms < 2000 { "right after it started".to_string() } else { format!("{secs} s after it started") };

    let ssh_level = place == Place::Ssh && crate::reconnect::ssh_connection_lost(Some(code));
    let (cause, hint): (Cause, Option<String>) = if ssh_level
        && any(&["could not resolve hostname", "name or service not known", "no such host is known"])
    {
        (Cause::UnknownHost, Some("The host name could not be found. Check the Host field (or the alias in the config file).".into()))
    } else if ssh_level && any(&["host key verification failed", "remote host identification has changed"]) {
        (
            Cause::HostKey,
            Some("Host key verification failed: the host is not in known_hosts yet, or its key changed. Connect once from a terminal to check and accept it.".into()),
        )
    } else if ssh_level && any(&["connection refused"]) {
        (
            Cause::ConnectionRefused,
            Some(
                "Connection refused: nothing accepts SSH at that host and port. Check the host, the Port field and that the SSH server runs.".into(),
            ),
        )
    } else if ssh_level && any(&["timed out", "no route to host", "network is unreachable", "host is unreachable"]) {
        (Cause::Unreachable, Some("The host could not be reached (timed out). Check the network, a VPN, a firewall, or the port.".into()))
    } else if place == Place::Ssh
        && any(&["identity file", "no such identity", "load key"])
        && any(&["not accessible", "no such file", "invalid format", "bad permissions"])
    {
        (
            Cause::KeyFileUnreadable,
            Some("ssh could not use the key file. Check the session's Key file path, and that the file is a private key.".into()),
        )
    } else if ssh_level && any(&["permission denied", "too many authentication failures", "authentication failed"]) {
        (
            Cause::PermissionDenied,
            Some(
                "The login was refused (Permission denied). Check the user, and the key: set the session's Key file, or load it into ssh-agent."
                    .into(),
            ),
        )
    } else if place != Place::Local && is_cd_failure(&lines) {
        let field = if place == Place::Ssh { "Remote folder" } else { "Linux folder" };
        (
            Cause::RemoteFolderMissing,
            Some(format!("The folder does not exist on the remote machine. Edit the session's {field}, or clear it to start in the home folder.")),
        )
    } else if is_not_found(&lines, &program) || (code == 127 && !program.is_empty()) {
        let hint = match place {
            Place::Ssh => format!("`{program}` does not exist on the remote machine. Edit the session's command; if the host has no bash, try sh."),
            Place::Wsl => format!("`{program}` does not exist in the distro. Edit the session's command, or install it there."),
            Place::Local => {
                format!("`{program}` was not found on this computer. Check that it is installed and on PATH, or edit the session's command.")
            }
        };
        (Cause::CommandNotFound, Some(hint))
    } else if ssh_level {
        (Cause::SshFailed, Some("ssh could not connect or log in. The lines above say why.".into()))
    } else {
        (Cause::Other, None)
    };
    let what = match place {
        Place::Ssh if ssh_level => "ssh",
        _ => "The process",
    };
    Some(Explanation { code, cause, summary: format!("{what} exited with code {code} {after}."), hint })
}

/// The program's name as a person typed it, without a folder, quotes or arguments.
fn program_name(command: &str) -> String {
    let c = command.trim();
    let first = if let Some(rest) = c.strip_prefix('"') {
        rest.split('"').next().unwrap_or_default()
    } else {
        c.split_whitespace().next().unwrap_or_default()
    };
    let leaf = first.rsplit(['/', '\\']).next().unwrap_or(first);
    leaf.chars().filter(|ch| !ch.is_control()).take(80).collect()
}

/// `cd` failed: bash `cd: /x: No such file or directory`, dash `can't cd to /x`, zsh
/// `cd: no such file or directory: /x`.
fn is_cd_failure(lines: &[String]) -> bool {
    lines.iter().any(|l| l.contains("can't cd") || (l.contains("cd:") && (l.contains("no such file or directory") || l.contains("not a directory"))))
}

/// The shell said the command isn't there: `bash: claude: command not found`, `sh: 1: claude: not
/// found`, zsh `command not found: claude`, PowerShell `The term 'claude' is not recognized`.
fn is_not_found(lines: &[String], program: &str) -> bool {
    let p = program.to_lowercase();
    lines.iter().any(|l| {
        l.contains("command not found")
            || l.contains("is not recognized as")
            || (l.ends_with("not found") && (p.is_empty() || l.contains(&p)))
            || (!p.is_empty() && l.contains(&format!("{p}: no such file or directory")))
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;

    fn ssh(code: i32, out: &str) -> Explanation {
        explain(Place::Ssh, Some(code), 1500, out, "bash").unwrap()
    }

    #[test]
    fn a_clean_late_or_unknown_exit_is_not_explained() {
        assert_eq!(explain(Place::Ssh, Some(0), 100, "cd: /x: No such file or directory", "bash"), None);
        assert_eq!(explain(Place::Ssh, None, 100, "", "bash"), None);
        assert_eq!(explain(Place::Ssh, Some(1), QUICK_EXIT_MS + 1, "", "bash"), None);
        assert_eq!(explain(Place::Ssh, Some(1), -5, "", "bash"), None);
        assert!(explain(Place::Local, Some(1), QUICK_EXIT_MS, "", "bash").is_some());
    }

    #[test]
    fn a_missing_remote_folder() {
        let e = ssh(1, "Welcome to Ubuntu\nbash: line 1: cd: /srv/nope: No such file or directory\nConnection to h closed.");
        assert_eq!(e.cause, Cause::RemoteFolderMissing);
        assert!(e.hint.as_deref().unwrap().contains("Remote folder"));
        assert_eq!(e.summary, "The process exited with code 1 right after it started.");
        assert_eq!(ssh(2, "sh: 1: cd: can't cd to /srv/nope").cause, Cause::RemoteFolderMissing);
        assert_eq!(ssh(1, "zsh:cd:1: no such file or directory: /srv/nope").cause, Cause::RemoteFolderMissing);
        // A local session has no remote folder.
        assert_ne!(explain(Place::Local, Some(1), 10, "cd: /x: No such file or directory", "x").unwrap().cause, Cause::RemoteFolderMissing);
    }

    #[test]
    fn a_missing_command() {
        let e = ssh(127, "bash: line 1: claude: command not found");
        assert_eq!(e.cause, Cause::CommandNotFound);
        assert!(e.hint.as_deref().unwrap().contains("`bash`") || e.hint.as_deref().unwrap().contains("sh"));
        let e = explain(Place::Ssh, Some(127), 900, "sh: 1: bash: not found", "bash").unwrap();
        assert_eq!(e.cause, Cause::CommandNotFound);
        assert!(e.hint.as_deref().unwrap().contains("try sh"));
        let e = explain(Place::Ssh, Some(127), 900, "", "/usr/local/bin/tool --x").unwrap();
        assert_eq!(e.cause, Cause::CommandNotFound);
        assert!(e.hint.as_deref().unwrap().starts_with("`tool`"));
        let ps = "claude : The term 'claude' is not recognized as a name of a cmdlet, function, script file, or executable program.";
        let e = explain(Place::Local, Some(1), 3000, ps, "claude").unwrap();
        assert_eq!(e.cause, Cause::CommandNotFound);
        assert!(e.hint.as_deref().unwrap().contains("this computer"));
        assert_eq!(e.summary, "The process exited with code 1 3 s after it started.");
        let e = explain(Place::Wsl, Some(127), 100, "bash: line 1: node: command not found", "node").unwrap();
        assert!(e.hint.as_deref().unwrap().contains("distro"));
    }

    #[test]
    fn ssh_connection_failures_say_which() {
        let cases = [
            ("alice@h: Permission denied (publickey,password).", Cause::PermissionDenied),
            ("ssh: connect to host h port 22: Connection refused", Cause::ConnectionRefused),
            ("ssh: Could not resolve hostname nope: Name or service not known", Cause::UnknownHost),
            ("ssh: Could not resolve hostname nope: No such host is known. ", Cause::UnknownHost),
            ("Host key verification failed.", Cause::HostKey),
            ("ssh: connect to host h port 22: Connection timed out", Cause::Unreachable),
            ("ssh: connect to host 10.0.0.9 port 22: No route to host", Cause::Unreachable),
            ("kex_exchange_identification: read: Connection reset", Cause::SshFailed),
        ];
        for (out, want) in cases {
            let e = ssh(255, out);
            assert_eq!(e.cause, want, "{out}");
            assert!(e.summary.starts_with("ssh exited with code 255"), "{}", e.summary);
            assert!(e.hint.is_some());
        }
        let key = ssh(255, "Warning: Identity file C:\\k\\id not accessible: No such file or directory.\nalice@h: Permission denied (publickey).");
        assert_eq!(key.cause, Cause::KeyFileUnreadable);
        // The same words from a remote program (not exit 255) are not an ssh failure.
        assert_eq!(ssh(1, "Permission denied").cause, Cause::Other);
    }

    #[test]
    fn hostile_output_is_only_searched() {
        let e = ssh(255, &"x".repeat(100_000));
        assert_eq!(e.cause, Cause::SshFailed);
        assert!(!e.hint.unwrap().contains('x'));
        let e = explain(Place::Ssh, Some(127), 10, "", "\u{1b}]0;evil\u{7}").unwrap();
        assert!(!e.hint.unwrap().contains('\u{1b}'));
    }
}
