//! Git state per live session: the poll, the `.git` watcher, the busy slot per repository, and
//! the fields the snapshot shows (port of the WPF `SessionViewModel` git half).
//!
//! Rules carried over (docs/wpf/lessons.md, "Never spawn a process on the UI thread"):
//! - Every git spawn runs on a worker thread and reports back with `engine.post`; nothing here
//!   blocks the engine thread.
//! - Don't poll what you can watch: [`RepoWatchers`] catches checkout/commit/stage at once (a
//!   shared watcher per git directory); the poll is for working-tree edits only. Focused
//!   session 10 s, others 120 s, WSL 30 s (a WSL "not a repo" answer is cached: every probe is a
//!   `wsl.exe` spawn). Focusing a session refreshes it at once.
//! - A session that pushed its branch with OSC 9001 is not polled: the pushed value wins.
//! - One git operation per repository at a time, keyed by the canonical repo root
//!   ([`worktrees::busy_key`]), so every worktree of one repo shares the slot.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use csm_core::models::{SessionKind, ShellSession};
use csm_services::git::watch::{RepoWatchers, WatchGuard};
use csm_services::git::{GitRepoStatus, git_info, menu_header, run, worktrees};

use crate::engine::{Ctx, Engine};
use crate::state::State;

pub(crate) const FOREGROUND_POLL: Duration = Duration::from_secs(10);
pub(crate) const BACKGROUND_POLL: Duration = Duration::from_secs(120);
pub(crate) const WSL_POLL: Duration = Duration::from_secs(30);
/// Probes started at once (a 50-session restore must not spawn 50 gits in one tick).
const MAX_PROBES: usize = 4;
/// Failed status reads in a row before a session's repo is taken to be gone.
const LOST_AFTER: u8 = 3;
/// "Never again" for a cached WSL "not a repo" (until the folder changes).
const NEVER: Duration = Duration::from_secs(60 * 60 * 24 * 365);

/// The engine's git runtime (in `Runtime::git`).
#[derive(Default)]
pub(crate) struct GitRt {
    pub(crate) sessions: HashMap<String, SessionGit>,
    /// Busy keys of repositories with an operation running.
    pub(crate) busy: HashSet<String>,
    last_focused: Option<String>,
    pub(crate) watchers: RepoWatchers,
}

/// What the poll knows about one live session's folder.
pub(crate) struct SessionGit {
    pub(crate) folder: String,
    pub(crate) repo_root: Option<String>,
    pub(crate) worktree_of: Option<String>,
    pub(crate) status: Option<GitRepoStatus>,
    git_dir: Option<String>,
    /// Repo root, "worktree of" and the watcher were resolved (once per repo).
    located: bool,
    next_due: Instant,
    inflight: bool,
    /// A refresh was asked for while a probe ran: probe again when it lands.
    again: bool,
    /// Status reads that failed in a row since the last one that worked.
    misses: u8,
    _watch: Option<WatchGuard>,
}

impl SessionGit {
    fn new(folder: &str, now: Instant) -> Self {
        SessionGit {
            folder: folder.to_owned(),
            repo_root: None,
            worktree_of: None,
            status: None,
            git_dir: None,
            located: false,
            next_due: now,
            inflight: false,
            again: false,
            misses: 0,
            _watch: None,
        }
    }

    /// Takes what a probe found: the status worked or not, and the repo's place when it was looked
    /// up. True when the root or "worktree of" changed. A failed read is often not a folder that
    /// stopped being a repo: a read that ran out of time on a busy machine, or a folder not ready
    /// yet (a drive after a wake). What was found stays until [`LOST_AFTER`] reads in a row have failed, so a
    /// worktree session does not leave its main checkout's row in the sidebar for a poll or two.
    /// A lookup that found no root (it ran out of time) is tried again on the next probe.
    fn take_probe(&mut self, status_ok: bool, loc: Option<Located>) -> bool {
        let mut changed = false;
        if let Some(l) = loc.filter(|l| l.root.is_some()) {
            self.located = true;
            changed |= self.repo_root != l.root || self.worktree_of != l.worktree_of;
            self.repo_root = l.root;
            self.worktree_of = l.worktree_of;
            self.git_dir = l.git_dir;
            self._watch = l.watch;
        }
        if status_ok {
            self.misses = 0;
            return changed;
        }
        self.misses = self.misses.saturating_add(1);
        // Looked up again by the next probe that works (the repo may have moved meanwhile).
        self.located = false;
        if self.misses >= LOST_AFTER && (self.repo_root.is_some() || self.worktree_of.is_some() || self.git_dir.is_some()) {
            // No longer a repo (deleted, moved).
            self.repo_root = None;
            self.worktree_of = None;
            self.git_dir = None;
            self._watch = None;
            changed = true;
        }
        changed
    }

    /// When the next probe is due, after one that just landed.
    fn next_due_after(&self, status_ok: bool, wsl: bool, focused: bool, now: Instant) -> Instant {
        if self.again {
            now
        } else if !status_ok && wsl && self.repo_root.is_none() {
            // A WSL folder that is not a repo (git there is slow to ask). One that was a repo is
            // asked again at the usual pace until it has failed [`LOST_AFTER`] times.
            now + NEVER
        } else {
            now + interval(wsl, focused)
        }
    }

    pub(crate) fn busy_key(&self) -> String {
        worktrees::busy_key(self.repo_root.as_deref(), Some(&self.folder))
    }
}

fn interval(wsl: bool, focused: bool) -> Duration {
    if wsl {
        WSL_POLL
    } else if focused {
        FOREGROUND_POLL
    } else {
        BACKGROUND_POLL
    }
}

/// A session whose folder git can be run in (local or WSL, with a folder).
pub(crate) fn has_git_folder(s: &ShellSession) -> bool {
    s.kind != SessionKind::Ssh && !s.working_folder.trim().is_empty()
}

/// Called on every engine wake-up: track live sessions, drop gone ones, start due probes.
pub(crate) fn tick(ctx: &mut Ctx<'_>) {
    let now = Instant::now();
    let state = &mut *ctx.state;
    let wanted: Vec<(String, String)> = state
        .app
        .sessions
        .iter()
        .filter(|s| !s.is_dormant && has_git_folder(s))
        .filter(|s| state.rt.sessions.get(&s.id).is_some_and(|rt| !rt.git_osc))
        .map(|s| (s.id.clone(), s.working_folder.clone()))
        .collect();
    let focused = state.rt.focused.clone();
    let git = &mut state.rt.git;
    let before = git.sessions.len();
    git.sessions.retain(|id, _| wanted.iter().any(|(w, _)| w == id));
    let mut changed = git.sessions.len() != before;
    for (id, folder) in &wanted {
        let fresh = git.sessions.get(id).is_none_or(|e| &e.folder != folder);
        if fresh {
            git.sessions.insert(id.clone(), SessionGit::new(folder, now));
            changed = true;
        }
    }
    if git.last_focused != focused {
        git.last_focused = focused.clone();
        if let Some(e) = focused.as_ref().and_then(|f| git.sessions.get_mut(f)) {
            if e.inflight {
                e.again = true;
            } else {
                e.next_due = now;
            }
        }
    }
    let running = git.sessions.values().filter(|e| e.inflight).count();
    let mut due: Vec<String> = git.sessions.iter().filter(|(_, e)| !e.inflight && now >= e.next_due).map(|(id, _)| id.clone()).collect();
    // The focused session first, then a stable order.
    due.sort_by_key(|id| (Some(id) != focused.as_ref(), id.clone()));
    for id in due.into_iter().take(MAX_PROBES.saturating_sub(running)) {
        start_probe(ctx, &id);
    }
    if changed {
        ctx.state.touch();
    }
}

/// What a probe found besides the status (resolved once per repo).
struct Located {
    root: Option<String>,
    worktree_of: Option<String>,
    git_dir: Option<String>,
    watch: Option<WatchGuard>,
}

fn start_probe(ctx: &mut Ctx<'_>, id: &str) {
    let watchers = ctx.state.rt.git.watchers.clone();
    let Some(e) = ctx.state.rt.git.sessions.get_mut(id) else { return };
    e.inflight = true;
    e.again = false;
    let folder = e.folder.clone();
    let locate = !e.located;
    let engine = ctx.engine.clone();
    let sid = id.to_owned();
    let spawned = std::thread::Builder::new().name("csm-git-poll".into()).spawn({
        let folder = folder.clone();
        move || {
            let status = run::status(&folder);
            let loc = (locate && status.is_some()).then(|| locate_repo(&folder, &engine, &watchers));
            engine.post(Box::new(move |ctx| apply_probe(ctx, &sid, &folder, status, loc)));
        }
    });
    if spawned.is_err()
        && let Some(e) = ctx.state.rt.git.sessions.get_mut(id)
    {
        e.inflight = false;
        e.next_due = Instant::now() + BACKGROUND_POLL;
    }
}

/// Repo root, "worktree of" and the watcher. On the probe's worker thread.
fn locate_repo(folder: &str, engine: &Engine, watchers: &RepoWatchers) -> Located {
    let root = run::repo_root(folder);
    let worktree_of = run::linked_worktree_of(folder, root.as_deref());
    let gd = run::git_dir(folder);
    let git_dir = gd.as_ref().map(|p| p.display().to_string());
    // `\\wsl$` change notifications are unreliable; WSL folders are polled instead.
    let watch = match (&gd, run::is_wsl_folder(folder)) {
        (Some(gd), false) => {
            let key = gd.display().to_string();
            let eng = engine.clone();
            watchers.acquire(
                gd,
                Arc::new(move || {
                    let k = key.clone();
                    eng.post(Box::new(move |ctx| on_git_dir_changed(ctx, &k)));
                }),
            )
        }
        _ => None,
    };
    Located { root, worktree_of, git_dir, watch }
}

fn apply_probe(ctx: &mut Ctx<'_>, id: &str, folder: &str, status: Option<GitRepoStatus>, loc: Option<Located>) {
    let now = Instant::now();
    let focused = ctx.state.rt.focused.as_deref() == Some(id);
    // Gone (closed, slept, folder edited): drop what the probe found.
    let Some(e) = ctx.state.rt.git.sessions.get_mut(id) else { return };
    if e.folder != folder {
        e.inflight = false;
        return;
    }
    e.inflight = false;
    let wsl = run::is_wsl_folder(folder);
    let found = loc.as_ref().and_then(|l| l.root.clone().map(|r| (r, l.worktree_of.clone().unwrap_or_default())));
    let status_ok = status.is_some();
    let mut changed = e.take_probe(status_ok, loc);
    e.next_due = e.next_due_after(status_ok, wsl, focused, now);
    e.again = false;
    // A failed read keeps the last status on the row (branch, changes) while the repo is still
    // taken to be there; it goes with the repo after [`LOST_AFTER`] failures.
    let keep_last = !status_ok && e.repo_root.is_some();
    if !keep_last && e.status != status {
        e.status = status;
        changed = true;
    }
    // Remembered with the session: its accent is the repository's, and the sidebar nests it by
    // these, asleep too (`nest_fields`). A probe that finds none (git failed, the folder is away
    // for a moment) leaves what was known.
    if let Some((root, worktree_of)) = found
        && let Some(s) = ctx
            .state
            .app
            .sessions
            .iter_mut()
            .find(|s| s.id == id && s.working_folder == folder && (s.repo_root != root || s.worktree_of.as_ref() != Some(&worktree_of)))
    {
        s.repo_root = root;
        s.worktree_of = Some(worktree_of);
        changed = true;
        ctx.state.persist();
    }
    if changed {
        ctx.state.touch();
    }
}

/// `HEAD` or `index` changed in a watched git directory: refresh the sessions using it.
fn on_git_dir_changed(ctx: &mut Ctx<'_>, git_dir: &str) {
    let now = Instant::now();
    for e in ctx.state.rt.git.sessions.values_mut().filter(|e| e.git_dir.as_deref() == Some(git_dir)) {
        if e.inflight {
            e.again = true;
        } else {
            e.next_due = now;
        }
    }
}

/// Re-reads git state for every live session on the repository with this busy key (after any
/// operation: a fetch moves only remote refs, which the watcher never sees).
pub(crate) fn refresh_repo(state: &mut State, key: &str) {
    let now = Instant::now();
    for e in state.rt.git.sessions.values_mut() {
        if e.busy_key() == key || worktrees::busy_key(None, Some(&e.folder)) == key {
            if e.inflight {
                e.again = true;
            } else {
                e.next_due = now;
            }
        }
    }
}

/// Claims the repository's busy slot. False when an operation is already running there.
pub(crate) fn claim(state: &mut State, key: &str) -> bool {
    let ok = state.rt.git.busy.insert(key.to_owned());
    if ok {
        state.touch();
    }
    ok
}

/// Releases the slot and refreshes the repository's sessions.
pub(crate) fn release(state: &mut State, key: &str) {
    state.rt.git.busy.remove(key);
    refresh_repo(state, key);
    state.touch();
}

/// The known repo root of a session (when the poll resolved it).
pub(crate) fn known_root(state: &State, id: &str) -> Option<String> {
    state.rt.git.sessions.get(id).and_then(|e| e.repo_root.clone())
}

/// Stores a status read by a tool (so the snapshot follows at once).
pub(crate) fn store_status(state: &mut State, id: &str, folder: &str, root: Option<&str>, status: Option<GitRepoStatus>) {
    if let Some(e) = state.rt.git.sessions.get_mut(id)
        && e.folder == folder
    {
        if e.repo_root.is_none() && root.is_some() {
            e.repo_root = root.map(str::to_owned);
        }
        if e.status != status {
            e.status = status;
            state.touch();
        }
    }
}

/// The git fields of a session's view.
#[derive(Debug, Default)]
pub(crate) struct GitFields {
    pub branch: Option<String>,
    pub dirty: bool,
    pub upstream: Option<String>,
    pub ahead: Option<i32>,
    pub behind: Option<i32>,
    pub changes: usize,
    pub worktree_of: Option<String>,
    pub repo_root: Option<String>,
    pub summary: Option<String>,
    pub busy: bool,
}

/// What the sidebar nests a session by (`repo_root`, `worktree_of`): the poll's when it has a
/// root; else what was remembered with the session (asleep, just started or restarted, or a shell
/// that reports its own branch), when both were. A session saved with a root but no "worktree of"
/// (before that was kept) gives nothing: taken for a main checkout, a worktree session would take
/// the others under it. Pure.
pub(crate) fn nest_fields(s: &ShellSession, g: &GitFields) -> (Option<String>, Option<String>) {
    if g.repo_root.is_some() {
        return (g.repo_root.clone(), g.worktree_of.clone());
    }
    match &s.worktree_of {
        Some(w) if !s.repo_root.is_empty() => (Some(s.repo_root.clone()), Some(w.clone()).filter(|w| !w.is_empty())),
        _ => (None, None),
    }
}

/// What the snapshot shows: the OSC 9001 push when there was one (it wins: the poll would show
/// the local folder's state over a remote one), else the poll's status.
pub(crate) fn view_fields(state: &State, s: &ShellSession) -> GitFields {
    let rt = state.rt.sessions.get(&s.id);
    if let Some(rt) = rt.filter(|r| r.git_osc) {
        return GitFields { branch: rt.git_branch.clone(), dirty: rt.git_dirty, ..GitFields::default() };
    }
    let Some(e) = state.rt.git.sessions.get(&s.id) else {
        return GitFields::default();
    };
    let busy = state.rt.git.busy.contains(&e.busy_key());
    let Some(st) = &e.status else {
        return GitFields { busy, repo_root: e.repo_root.clone(), worktree_of: e.worktree_of.clone(), ..GitFields::default() };
    };
    let (branch, dirty) = git_info(Some(st));
    let summary = menu_header(st.branch.as_deref(), st.upstream.as_deref(), st.ahead, st.behind, st.changes.len(), e.worktree_of.as_deref());
    GitFields {
        branch,
        dirty,
        upstream: st.upstream.clone(),
        ahead: st.ahead,
        behind: st.behind,
        changes: st.changes.len(),
        worktree_of: e.worktree_of.clone(),
        repo_root: e.repo_root.clone(),
        summary: Some(summary),
        busy,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_operation_per_repository_shared_by_its_worktrees() {
        let mut state = State::default();
        let now = Instant::now();
        let mut main = SessionGit::new(r"C:\src\repo", now);
        main.repo_root = Some("C:/src/repo".into());
        let mut wt = SessionGit::new(r"C:\src\repo-feat", now);
        wt.repo_root = Some("c:/SRC/repo".into());
        let other = SessionGit::new(r"C:\src\other", now);
        assert_eq!(main.busy_key(), wt.busy_key(), "every worktree of a repo shares the slot");
        assert_ne!(main.busy_key(), other.busy_key());
        let key = main.busy_key();
        state.rt.git.sessions.insert("m".into(), main);
        state.rt.git.sessions.insert("w".into(), wt);
        assert!(claim(&mut state, &key));
        assert!(!claim(&mut state, &key), "a second operation on the same repo is refused");
        release(&mut state, &key);
        assert!(claim(&mut state, &key));
    }

    fn found(root: Option<&str>, worktree_of: Option<&str>) -> Option<Located> {
        Some(Located { root: root.map(Into::into), worktree_of: worktree_of.map(Into::into), git_dir: None, watch: None })
    }

    /// A worktree session keeps its repo through a failed status read (a held git lock, a read
    /// that ran out of time): the sidebar keeps it under its main checkout's row.
    #[test]
    fn a_failed_status_read_keeps_the_repo_until_it_fails_again_and_again() {
        let mut e = SessionGit::new(r"C:\src\repo-feat", Instant::now());
        assert!(e.take_probe(true, found(Some("C:/src/repo"), Some("repo"))));
        assert!(e.located);

        assert!(!e.take_probe(false, None), "one failed read changes nothing shown");
        assert_eq!(e.repo_root.as_deref(), Some("C:/src/repo"));
        assert_eq!(e.worktree_of.as_deref(), Some("repo"));
        assert!(!e.located, "the next read that works looks the repo up again");

        // It works again: found anew, nothing changed.
        assert!(!e.take_probe(true, found(Some("C:/src/repo"), Some("repo"))));
        assert_eq!(e.misses, 0);

        // The folder really stopped being a repo: gone after LOST_AFTER failures in a row.
        for _ in 1..LOST_AFTER {
            assert!(!e.take_probe(false, None));
            assert!(e.repo_root.is_some());
        }
        assert!(e.take_probe(false, None));
        assert_eq!((e.repo_root.as_deref(), e.worktree_of.as_deref()), (None, None));
        assert!(!e.take_probe(false, None), "a folder that is not a repo changes nothing more");
    }

    /// A WSL repo whose status read failed once is asked again at the WSL pace, not never; a WSL
    /// folder that is no repo (or no longer one) is not asked again.
    #[test]
    fn a_wsl_repo_is_asked_again_after_a_failed_read() {
        let now = Instant::now();
        let mut e = SessionGit::new(r"\\wsl$\Ubuntu\src\repo", now);
        assert_eq!(e.next_due_after(false, true, false, now), now + NEVER, "never a repo");
        e.take_probe(true, found(Some("/src/repo"), None));
        e.take_probe(false, None);
        assert_eq!(e.next_due_after(false, true, false, now), now + interval(true, false));
        for _ in 1..LOST_AFTER {
            e.take_probe(false, None);
        }
        assert_eq!(e.next_due_after(false, true, false, now), now + NEVER, "gone after LOST_AFTER failures");
    }

    /// Asleep, just restarted, or before git was asked: the sidebar nests the session by what was
    /// remembered with it, and only when it is known whether it is a worktree.
    #[test]
    fn nesting_falls_back_to_what_was_remembered_only_when_it_is_complete() {
        let none = GitFields::default();
        let main = ShellSession { repo_root: "C:/src/repo".into(), worktree_of: Some(String::new()), ..Default::default() };
        assert_eq!(nest_fields(&main, &none), (Some("C:/src/repo".into()), None));
        let wt = ShellSession { repo_root: "C:/src/repo".into(), worktree_of: Some("repo".into()), ..Default::default() };
        assert_eq!(nest_fields(&wt, &none), (Some("C:/src/repo".into()), Some("repo".into())));
        let old = ShellSession { repo_root: "C:/src/repo".into(), worktree_of: None, ..Default::default() };
        assert_eq!(nest_fields(&old, &none), (None, None), "saved before worktree_of was kept");
        let live = GitFields { repo_root: Some("D:/other".into()), ..GitFields::default() };
        assert_eq!(nest_fields(&wt, &live), (Some("D:/other".into()), None), "the poll wins");
    }

    /// A lookup that found no root (it ran out of time) is not taken as done: the next probe
    /// looks again, and what was known stays meanwhile.
    #[test]
    fn a_lookup_without_a_root_is_tried_again() {
        let mut e = SessionGit::new(r"C:\src\repo", Instant::now());
        assert!(!e.take_probe(true, found(None, None)));
        assert!(!e.located, "looked up again next time");
        assert!(e.take_probe(true, found(Some("C:/src/repo"), None)));
        assert!(e.located);
        assert_eq!(e.repo_root.as_deref(), Some("C:/src/repo"));
    }
}
