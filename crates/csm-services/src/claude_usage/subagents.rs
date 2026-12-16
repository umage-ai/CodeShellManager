//! Reads the files Claude Code keeps beside a subagent's transcript: `agent-<id>.meta.json` and,
//! in a workflow run folder (`subagents/workflows/<run id>/`), `journal.jsonl`. Not a documented
//! API: every read is capped, every failure shows less. The parsing is in
//! `csm_core::subagents`. Reads the disk: worker threads only.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use csm_core::subagents::{Journal, MetaInfo, parse_journal, parse_meta};

/// Most bytes read of a meta file or a journal.
pub const MAX_FILE: u64 = 4 * 1024 * 1024;
/// Most agents looked at per session in one pass.
pub const MAX_SCAN: usize = 400;

/// A subagent transcript found on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub id: String,
    pub transcript: PathBuf,
    /// The workflow run folder it sits in: `(run id, folder)`.
    pub run: Option<(String, PathBuf)>,
    pub mtime_ms: Option<i64>,
}

/// The workflow run a transcript path belongs to: the folder directly below a `workflows` folder.
pub fn run_of(transcript: &Path) -> Option<(String, PathBuf)> {
    let mut dir = transcript.parent()?;
    loop {
        let parent = dir.parent()?;
        if parent.file_name().is_some_and(|n| n == "workflows") {
            let id = dir.file_name()?.to_str()?.to_owned();
            return Some((id, dir.to_path_buf()));
        }
        dir = parent;
    }
}

fn mtime_ms(p: &Path) -> Option<i64> {
    let m = fs::metadata(p).ok()?.modified().ok()?;
    i64::try_from(m.duration_since(UNIX_EPOCH).ok()?.as_millis()).ok()
}

/// The subagent transcripts of a main transcript, newest-first and capped at [`MAX_SCAN`].
pub fn find(main: &Path) -> Vec<Found> {
    found_of(super::discover::subagent_files(main))
}

fn found_of(files: Vec<(String, PathBuf)>) -> Vec<Found> {
    let mut v: Vec<Found> = files.into_iter().map(|(id, p)| Found { run: run_of(&p), mtime_ms: mtime_ms(&p), id, transcript: p }).collect();
    v.sort_by(|a, b| b.mtime_ms.cmp(&a.mtime_ms).then(a.id.cmp(&b.id)));
    v.truncate(MAX_SCAN);
    v
}

/// How recently a folder may have changed for its listing to be kept: a file added in the same
/// clock tick as the listing would not change the folder's time again.
const SETTLE: Duration = Duration::from_secs(2);

/// A main transcript's subagent files as last listed, and the folders that listing read.
#[derive(Debug)]
struct Listing {
    files: Vec<(String, PathBuf)>,
    dirs: Vec<(PathBuf, Option<SystemTime>)>,
    /// A folder had changed within [`Cache::settle`] of the listing: list again next time.
    fresh: bool,
}

fn read_capped(p: &Path) -> Option<String> {
    let f = fs::File::open(p).ok()?;
    let mut buf = Vec::new();
    f.take(MAX_FILE).read_to_end(&mut buf).ok()?;
    Some(String::from_utf8_lossy(&buf).into_owned())
}

type Stamp = (Option<i64>, u64);

fn stamp(p: &Path) -> Option<Stamp> {
    let m = fs::metadata(p).ok()?;
    Some((m.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).and_then(|d| i64::try_from(d.as_millis()).ok()), m.len()))
}

/// Parsed meta files and journals, read again only when their size or time changed, and each
/// main transcript's subagent files, listed again only when one of the folders changed. What a
/// pass did not use is dropped by [`Cache::sweep`].
#[derive(Debug)]
pub struct Cache {
    metas: HashMap<PathBuf, (Stamp, MetaInfo)>,
    journals: HashMap<PathBuf, (Stamp, Journal)>,
    listings: HashMap<PathBuf, Listing>,
    /// What was asked for since the last sweep.
    used_metas: HashSet<PathBuf>,
    used_journals: HashSet<PathBuf>,
    used_mains: HashSet<PathBuf>,
    /// Files read (opened and parsed) so far: what the cache is there to keep low.
    reads: u64,
    /// Subagent folders listed so far.
    walks: u64,
    /// See [`SETTLE`] (tests set it to zero).
    pub settle: Duration,
}

impl Default for Cache {
    fn default() -> Self {
        Self {
            metas: HashMap::new(),
            journals: HashMap::new(),
            listings: HashMap::new(),
            used_metas: HashSet::new(),
            used_journals: HashSet::new(),
            used_mains: HashSet::new(),
            reads: 0,
            walks: 0,
            settle: SETTLE,
        }
    }
}

impl Cache {
    /// The meta of a transcript (`agent-<id>.jsonl` → `agent-<id>.meta.json`); empty when missing.
    pub fn meta(&mut self, transcript: &Path) -> MetaInfo {
        let p = transcript.with_extension("meta.json");
        self.used_metas.insert(p.clone());
        let Some(s) = stamp(&p) else {
            self.metas.remove(&p);
            return MetaInfo::default();
        };
        if let Some((old, m)) = self.metas.get(&p)
            && *old == s
        {
            return m.clone();
        }
        self.reads += 1;
        let m = read_capped(&p).map(|t| parse_meta(&t)).unwrap_or_default();
        self.metas.insert(p, (s, m.clone()));
        m
    }

    /// The journal of a run folder; empty when missing.
    pub fn journal(&mut self, run_dir: &Path) -> Journal {
        let p = run_dir.join("journal.jsonl");
        self.used_journals.insert(p.clone());
        let Some(s) = stamp(&p) else {
            self.journals.remove(&p);
            return Journal::default();
        };
        if let Some((old, j)) = self.journals.get(&p)
            && *old == s
        {
            return j.clone();
        }
        self.reads += 1;
        let j = read_capped(&p).map(|t| parse_journal(&t)).unwrap_or_default();
        self.journals.insert(p, (s, j.clone()));
        j
    }

    /// [`find`], listing the folders again only when one of them changed (each folder's own
    /// time is checked: a file added deep down does not change its parents'). The files' own
    /// times are read every time (they say whether an agent still runs).
    pub fn find(&mut self, main: &Path) -> Vec<Found> {
        self.used_mains.insert(main.to_path_buf());
        let keep = self.listings.get(main).is_some_and(|l| !l.fresh && l.dirs.iter().all(|(d, m)| super::discover::dir_mtime(d) == *m));
        if !keep {
            self.walks += 1;
            let (files, dirs) = super::discover::subagent_files_and_dirs(main);
            let now = SystemTime::now();
            let fresh = dirs.iter().any(|(_, m)| m.is_some_and(|m| !now.duration_since(m).is_ok_and(|age| age >= self.settle)));
            self.listings.insert(main.to_path_buf(), Listing { files, dirs, fresh });
        }
        found_of(self.listings.get(main).map(|l| l.files.clone()).unwrap_or_default())
    }

    /// How many meta files and journals were read (not answered from the cache) so far.
    pub fn reads(&self) -> u64 {
        self.reads
    }

    /// How many times subagent folders were listed (not answered from the cache) so far.
    pub fn walks(&self) -> u64 {
        self.walks
    }

    /// Forgets what was not asked for since the last sweep (once per pass over every followed
    /// session: a session's subagents, or the session, went away).
    pub fn sweep(&mut self) {
        let (metas, journals, mains) =
            (std::mem::take(&mut self.used_metas), std::mem::take(&mut self.used_journals), std::mem::take(&mut self.used_mains));
        self.metas.retain(|p, _| metas.contains(p));
        self.journals.retain(|p, _| journals.contains(p));
        self.listings.retain(|p, _| mains.contains(p));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn run_folder_is_the_one_below_workflows() {
        let (id, dir) = run_of(Path::new("/p/s/subagents/workflows/wf_1/agent-a.jsonl")).unwrap();
        assert_eq!(id, "wf_1");
        assert!(dir.ends_with("wf_1"));
        assert!(run_of(Path::new("/p/s/subagents/agent-a.jsonl")).is_none());
        // Deeper nesting still names the run folder.
        assert_eq!(run_of(Path::new("/p/subagents/workflows/wf_2/x/agent-a.jsonl")).unwrap().0, "wf_2");
    }

    #[test]
    fn finds_agents_reads_meta_and_journal_and_survives_garbage() {
        let d = tempfile::tempdir().unwrap();
        let main = d.path().join("sid.jsonl");
        fs::write(&main, "").unwrap();
        let sub = d.path().join("sid").join("subagents");
        let run = sub.join("workflows").join("wf_x");
        fs::create_dir_all(&run).unwrap();
        fs::write(sub.join("agent-a1.jsonl"), "").unwrap();
        fs::write(sub.join("agent-a1.meta.json"), r#"{"description":"Explore","finished":true}"#).unwrap();
        fs::write(run.join("agent-w1.jsonl"), "").unwrap();
        fs::write(run.join("agent-w1.meta.json"), [0xff_u8, 0xfe, b'{']).unwrap();
        fs::write(run.join("agent-w2.jsonl"), "").unwrap();
        fs::write(run.join("journal.jsonl"), "{\"type\":\"started\",\"agentId\":\"w2\",\"label\":\"L\"}\n\u{0}garbage\n").unwrap();
        fs::write(sub.join("agent-.jsonl"), "").unwrap();
        fs::write(sub.join("notes.txt"), "x").unwrap();

        let found = find(&main);
        assert_eq!(found.len(), 3);
        let mut cache = Cache::default();
        let a1 = found.iter().find(|f| f.id == "a1").unwrap();
        assert_eq!(cache.meta(&a1.transcript).finished, Some(true));
        assert!(a1.run.is_none());
        let w1 = found.iter().find(|f| f.id == "w1").unwrap();
        assert_eq!(cache.meta(&w1.transcript), MetaInfo::default());
        let (rid, rdir) = w1.run.clone().unwrap();
        assert_eq!(rid, "wf_x");
        let j = cache.journal(&rdir);
        assert_eq!(j.started.len(), 1);
        assert_eq!(j.bad_lines, 1);
        // A change is noticed.
        fs::write(sub.join("agent-a1.meta.json"), r#"{"description":"Explore","finished":false,"model":"m"}"#).unwrap();
        assert_eq!(cache.meta(&a1.transcript).finished, Some(false));
        // A folder without journal or meta is just empty.
        assert_eq!(cache.journal(d.path()), Journal::default());
        // Kept while used, dropped by the first sweep after they were not.
        cache.sweep();
        assert!(!cache.metas.is_empty() && !cache.journals.is_empty());
        cache.sweep();
        assert!(cache.metas.is_empty() && cache.journals.is_empty());
    }

    #[test]
    fn the_listing_is_kept_until_a_folder_changes() {
        let d = tempfile::tempdir().unwrap();
        let main = d.path().join("sid.jsonl");
        fs::write(&main, "").unwrap();
        let mut cache = Cache { settle: Duration::ZERO, ..Cache::default() };
        // No subagents folder yet: its appearance is noticed.
        assert!(cache.find(&main).is_empty());
        assert!(cache.find(&main).is_empty());
        assert_eq!(cache.walks(), 1);
        let sub = d.path().join("sid").join("subagents");
        let run = sub.join("workflows").join("wf_x");
        fs::create_dir_all(&run).unwrap();
        fs::write(sub.join("agent-a1.jsonl"), "").unwrap();
        assert_eq!(cache.find(&main).len(), 1);
        assert_eq!(cache.walks(), 2);
        for _ in 0..5 {
            assert_eq!(cache.find(&main).len(), 1);
        }
        assert_eq!(cache.walks(), 2, "unchanged folders are not listed again");
        // A file added two levels down changes only its own folder's time.
        std::thread::sleep(Duration::from_millis(20));
        fs::write(run.join("agent-w1.jsonl"), "").unwrap();
        let found = cache.find(&main);
        assert_eq!(found.iter().map(|f| f.id.as_str()).collect::<HashSet<_>>(), HashSet::from(["a1", "w1"]));
        assert_eq!(found, find(&main), "the same answer as a fresh listing");
        // A folder that changed just now is listed again until it settles.
        let mut eager = Cache::default();
        eager.find(&main);
        eager.find(&main);
        assert_eq!(eager.walks(), 2);
        eager.sweep();
        eager.sweep();
        assert!(eager.listings.is_empty());
    }
}
