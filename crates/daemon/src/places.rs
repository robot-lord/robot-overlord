//! Where a session has worked: the git checkouts (top folder and branch)
//! its agent ran in, kept in `session_places` (`Db::note_place`). Plain
//! code, no AI. (The rules: "Sessions that change folder" in
//! `docs/architecture.md`.)
//!
//! A place is a checkout's top folder plus the branch checked out there:
//! never a file or a subfolder. A folder outside git is not recorded here
//! (`/tmp`, `~`: noise); only a session's own `note_workspace` can note
//! one. rlord's `.rlord-latest` trees are never recorded.
//!
//! Signals, all from what rlord already gets:
//! - every hook of a session's own conversation (`saw`, from
//!   `methods::hook_emit_in`): its `cwd` (Codex: a shell call's own
//!   `workdir` when the payload has one);
//! - a turn's end (Claude and Codex `Stop` / `StopFailure`, OpenCode's
//!   `Ended`): a look even when `cwd` didn't change, for a branch switch;
//! - a stop of any kind (`stopped`, from `recheck::note_head`).
//!
//! The hook path does no git and no DB work: one mutex, one map look-up,
//! one string compare, and on a change one non-blocking send on a bounded
//! queue (full: dropped, and the next hook tries again). One worker
//! thread resolves what was queued, latest first per session and at most
//! once per session every `INTERVAL`: a folder seen before costs no git
//! (cached), and its branch and commit are read again only when its
//! `logs/HEAD` moved (`recheck::git_stamp`). Every git call is bounded and
//! none runs under the DB lock.

use std::collections::HashMap;
use std::path::Path;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use rlord_core::db::PlaceSeen;

use crate::Daemon;

/// The queue between the hooks and the worker.
const QUEUE: usize = 256;
/// The least time between two resolutions of one session's place.
const INTERVAL: Duration = Duration::from_secs(5);
/// Folders whose checkout is remembered.
const CACHE: usize = 256;
/// An unchanged place is written again (its `last_seen`) after this long.
const TOUCH: Duration = Duration::from_secs(600);
/// How long a folder found outside any repo is taken as such before git
/// is asked again (it may become one).
const NOT_A_REPO_FOR: Duration = Duration::from_secs(60);

/// One look to make: session `id` is in folder `cwd`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Seen {
    pub id: String,
    pub cwd: String,
    /// `hook`, `stop` or `look`.
    pub source: &'static str,
    /// The session stopped: forget it once noted.
    pub stop: bool,
    /// Checked by the worker before anything is noted: the hook ran in
    /// the session's own pane (a tmux call, never under a lock, and only
    /// for a changed place).
    pub check: Option<PaneCheck>,
}

/// A hook's pane, to compare with its session's (`methods::own_pane`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PaneCheck {
    /// The session's tmux session.
    pub session: String,
    /// The pane the hook ran in.
    pub pane: String,
}

/// The hooks' side: what each session's hooks last said, and the queue.
#[derive(Default)]
pub struct Places {
    last: Mutex<HashMap<String, Last>>,
    tx: Mutex<Option<SyncSender<Seen>>>,
}

/// What one hook says about where its session works.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct HookSeen<'a> {
    /// The agent's own folder (Codex: its thread's).
    pub cwd: &'a str,
    /// Codex: a shell call's own folder, absolute.
    pub workdir: Option<&'a str>,
    /// A turn's end (the branch may have changed under the same folder).
    pub turn_end: bool,
}

/// A session's last hooks, as `saw` keeps them.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Last {
    /// The folder last queued.
    place: String,
    /// The agent's own folder, as its hooks last said.
    cwd: String,
    /// Codex: the shell calls' folder, kept until the agent's own folder
    /// changes (see `saw`).
    workdir: Option<String>,
}

impl Places {
    /// A queue for tests (the worker's side is theirs).
    #[cfg(test)]
    pub(crate) fn with_queue(cap: usize) -> (Places, Receiver<Seen>) {
        let (tx, rx) = mpsc::sync_channel(cap);
        let p = Places::default();
        *p.tx.lock().unwrap() = Some(tx);
        (p, rx)
    }

    fn send(&self, s: Seen) -> bool {
        let tx = self.tx.lock().unwrap_or_else(|e| e.into_inner());
        // (Full or gone: dropped.)
        tx.as_ref().is_some_and(|t| t.try_send(s).is_ok())
    }

    /// A hook of session `id`'s own conversation (`h`). Its place is the
    /// shell calls' `workdir` while there is one, else its own folder;
    /// queued only when that changed, or at a turn's end. A `workdir` is
    /// kept until the agent's own folder changes: no hook without one (a
    /// Stop, a prompt, an `apply_patch`) undoes it, so Codex doesn't flip
    /// between the two. Queued as `hook` when the place changed from one
    /// seen before; else `stop` (a turn's end) or `look` (the first hook
    /// since the daemon started): such a look of a place already recorded
    /// never outranks a newer place a tool or a move wrote
    /// (`Db::note_place`). A `workdir` outside any checkout (no `.git` at
    /// or above it: a few stats, only for a new one) is ignored: the place
    /// stays as it was. `check`: the hook's pane, sent along only with a
    /// changed place for the worker to compare (a tmux call, outside every
    /// lock; a repeat costs none). Never blocks.
    pub(crate) fn saw(&self, id: &str, h: &HookSeen, check: Option<&PaneCheck>) {
        if !h.cwd.starts_with('/') {
            return;
        }
        let mut last = self.last.lock().unwrap_or_else(|e| e.into_inner());
        let prev = last.get(id).cloned();
        let mut next = prev.clone().unwrap_or(Last {
            place: String::new(),
            cwd: h.cwd.to_string(),
            workdir: None,
        });
        let workdir = h
            .workdir
            .filter(|w| w.starts_with('/'))
            .filter(|w| next.workdir.as_deref() == Some(*w) || in_checkout(w));
        match workdir {
            Some(w) => next.workdir = Some(w.to_string()),
            None if next.cwd != h.cwd => next.workdir = None,
            None => {}
        }
        next.cwd = h.cwd.to_string();
        let place = next.workdir.clone().unwrap_or_else(|| next.cwd.clone());
        let changed = prev.as_ref().is_none_or(|p| p.place != place);
        if !changed && !h.turn_end {
            last.insert(id.to_string(), next);
            return;
        }
        let sent = self.send(Seen {
            id: id.to_string(),
            cwd: place.clone(),
            source: match (changed && prev.is_some(), h.turn_end) {
                (true, _) => "hook",
                (false, true) => "stop",
                (false, false) => "look",
            },
            stop: false,
            check: check.filter(|_| changed).cloned(),
        });
        // (A changed place not sent: the map stays as it was, so the next
        // hook tries again.)
        if sent || !changed {
            next.place = if sent { place } else { next.place };
            last.insert(id.to_string(), next);
        }
    }

    /// `saw` for a folder known to be the session's own (OpenCode's
    /// fixed one), with no workdir.
    pub(crate) fn saw_folder(&self, id: &str, cwd: &str, turn_end: bool) {
        let h = HookSeen {
            cwd,
            workdir: None,
            turn_end,
        };
        self.saw(id, &h, None);
    }

    /// A hook's place was refused by the worker (`PaneCheck`): forgotten,
    /// so the session's own next hook queues it again.
    pub(crate) fn forget(&self, id: &str) {
        self.last
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(id);
    }

    /// Session `id` stopped (any way): one last look where it was (its
    /// last place seen, else `home`), and it is forgotten here.
    pub(crate) fn stopped(&self, id: &str, home: &str) {
        let cwd = self
            .last
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(id)
            .map(|l| l.place)
            .filter(|p| !p.is_empty())
            .unwrap_or_else(|| home.to_string());
        if cwd.starts_with('/') {
            self.send(Seen {
                id: id.to_string(),
                cwd,
                source: "stop",
                stop: true,
                check: None,
            });
        }
    }

    #[cfg(test)]
    fn last_of(&self, id: &str) -> Option<String> {
        self.last.lock().unwrap().get(id).map(|l| l.place.clone())
    }
}

/// Start the worker.
pub fn start(d: &Arc<Daemon>) {
    let (tx, rx) = mpsc::sync_channel::<Seen>(QUEUE);
    *d.places.tx.lock().unwrap_or_else(|e| e.into_inner()) = Some(tx);
    let me = Arc::downgrade(d);
    std::thread::spawn(move || run(me, rx));
}

fn run(me: std::sync::Weak<Daemon>, rx: Receiver<Seen>) {
    let mut w = Worker::new(&crate::recheck::git_read, &crate::recheck::git_stamp);
    let mut pending: HashMap<String, Seen> = HashMap::new();
    loop {
        let wait = w.next_due(&pending).unwrap_or(Duration::from_secs(60));
        match rx.recv_timeout(wait) {
            Ok(s) => queue(&mut pending, s),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
        while let Ok(s) = rx.try_recv() {
            queue(&mut pending, s);
        }
        let Some(d) = me.upgrade() else {
            return;
        };
        let mut changed = false;
        for s in w.due(&mut pending) {
            // (tmux and git here, outside every lock.)
            if let Some(c) = &s.check {
                if !crate::methods::own_pane(&c.session, &c.pane) {
                    d.places.forget(&s.id);
                    continue;
                }
            }
            let Some(p) = w.take(&s) else {
                continue;
            };
            let seen = PlaceSeen {
                path: &p.path,
                branch: &p.branch,
                repo_path: p.repo.as_deref(),
                head: p.head.as_deref(),
                source: s.source,
                why: None,
            };
            match d.db().note_place(&s.id, &seen, rlord_core::types::now_ms()) {
                Ok(entered) => changed |= entered,
                Err(e) => tracing::debug!(session = %s.id, error = %e, "noting a place"),
            }
        }
        // (A new newest place shows in the list: clients refetch.)
        if changed {
            d.changed();
        }
    }
}

/// Latest wins per session; a stop stays a stop.
fn queue(pending: &mut HashMap<String, Seen>, s: Seen) {
    let stop = s.stop || pending.get(&s.id).is_some_and(|p| p.stop);
    pending.insert(s.id.clone(), Seen { stop, ..s });
}

/// A place as resolved from a folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Resolved {
    /// The checkout's top folder.
    pub path: String,
    /// '' when detached.
    pub branch: String,
    pub repo: Option<String>,
    pub head: Option<String>,
}

/// A folder's checkout, as last read.
struct Checkout {
    /// None: not in a repo (or one of rlord's own trees).
    place: Option<Resolved>,
    /// Its `logs/HEAD` when read: unchanged, nothing is read again.
    stamp: Option<SystemTime>,
    used: Instant,
    /// When git was first asked about it.
    read: Instant,
}

pub(crate) type Git<'a> = dyn Fn(&str, &[&str]) -> Option<String> + 'a;
type Stamp<'a> = dyn Fn(&str) -> Option<SystemTime> + 'a;

/// The worker's state: the folder cache, when each session was last
/// resolved, and what was last written for it.
pub(crate) struct Worker<'a> {
    git: &'a Git<'a>,
    stamp: &'a Stamp<'a>,
    cache: HashMap<String, Checkout>,
    last_run: HashMap<String, Instant>,
    noted: HashMap<String, (Resolved, Instant)>,
    /// How long a "not a repo" answer is kept (`NOT_A_REPO_FOR`).
    not_a_repo_for: Duration,
}

impl<'a> Worker<'a> {
    pub(crate) fn new(git: &'a Git<'a>, stamp: &'a Stamp<'a>) -> Self {
        Worker {
            git,
            stamp,
            cache: HashMap::new(),
            last_run: HashMap::new(),
            noted: HashMap::new(),
            not_a_repo_for: NOT_A_REPO_FOR,
        }
    }

    /// How long until the first pending session may be resolved.
    fn next_due(&self, pending: &HashMap<String, Seen>) -> Option<Duration> {
        let now = Instant::now();
        pending
            .keys()
            .map(|id| match self.last_run.get(id) {
                Some(t) => INTERVAL.saturating_sub(now.duration_since(*t)),
                None => Duration::ZERO,
            })
            .min()
    }

    /// The pending looks whose session may be resolved now (at most once
    /// every `INTERVAL`), taken out of `pending`.
    fn due(&mut self, pending: &mut HashMap<String, Seen>) -> Vec<Seen> {
        let now = Instant::now();
        self.last_run
            .retain(|_, t| now.duration_since(*t) < INTERVAL);
        let ids: Vec<String> = pending
            .keys()
            .filter(|id| !self.last_run.contains_key(*id))
            .cloned()
            .collect();
        ids.into_iter()
            .filter_map(|id| {
                self.last_run.insert(id.clone(), now);
                pending.remove(&id)
            })
            .collect()
    }

    /// What to write for look `s`: its place, or None (not a repo, gone,
    /// or a look, not a change, of the same place as last written,
    /// recently). A change the hooks saw (`hook`) is always written: a
    /// tool or a move may have written another place since (outside this
    /// worker), and the change takes it back.
    pub(crate) fn take(&mut self, s: &Seen) -> Option<Resolved> {
        let r = self.resolve(&s.cwd);
        let fresh = s.source != "hook"
            && r.as_ref().is_some_and(|r| {
                self.noted
                    .get(&s.id)
                    .is_some_and(|(n, at)| n == r && at.elapsed() < TOUCH)
            });
        if s.stop {
            self.noted.remove(&s.id);
        } else if let Some(r) = &r {
            if !fresh {
                self.noted.insert(s.id.clone(), (r.clone(), Instant::now()));
            }
        }
        r.filter(|_| !fresh)
    }

    /// The checkout folder `cwd` is in, with its branch and commit.
    pub(crate) fn resolve(&mut self, cwd: &str) -> Option<Resolved> {
        if rlord_tree(cwd) || !Path::new(cwd).is_dir() {
            self.cache.remove(cwd);
            return None;
        }
        // ("Not a repo" is kept a minute only: it may become one.)
        let ttl = self.not_a_repo_for;
        if self
            .cache
            .get(cwd)
            .is_some_and(|c| c.place.is_none() && c.read.elapsed() >= ttl)
        {
            self.cache.remove(cwd);
        }
        if let Some(c) = self.cache.get_mut(cwd) {
            c.used = Instant::now();
            let p = c.place.clone()?;
            let stamp = (self.stamp)(&p.path);
            if stamp.is_some() && stamp == c.stamp {
                return Some(p);
            }
            let (branch, head) = read_head(self.git, &p.path);
            let p = Resolved { branch, head, ..p };
            c.place = Some(p.clone());
            c.stamp = stamp;
            return Some(p);
        }
        let place = look(self.git, cwd);
        let stamp = place.as_ref().and_then(|p| (self.stamp)(&p.path));
        if self.cache.len() >= CACHE {
            if let Some(k) = self
                .cache
                .iter()
                .min_by_key(|(_, c)| c.used)
                .map(|(k, _)| k.clone())
            {
                self.cache.remove(&k);
            }
        }
        self.cache.insert(
            cwd.to_string(),
            Checkout {
                place: place.clone(),
                stamp,
                used: Instant::now(),
                read: Instant::now(),
            },
        );
        place
    }
}

/// Folder `cwd`'s checkout from git (None: not in a repo, or one of
/// rlord's own trees): one call (two for a repo with no
/// commit yet).
pub(crate) fn look(git: &Git<'_>, cwd: &str) -> Option<Resolved> {
    let all = git(
        cwd,
        &[
            "rev-parse",
            "--show-toplevel",
            "--git-common-dir",
            "HEAD",
            "--symbolic-full-name",
            "HEAD",
        ],
    );
    let (top, common, head, branch) = match all {
        Some(out) => {
            let l: Vec<&str> = out.lines().map(str::trim).collect();
            if l.len() < 4 {
                return None;
            }
            (
                l[0].to_string(),
                l[1].to_string(),
                Some(l[2].to_string()),
                branch_of(l[3]),
            )
        }
        // No commit yet (HEAD names nothing), or not a repo.
        None => {
            let out = git(cwd, &["rev-parse", "--show-toplevel", "--git-common-dir"])?;
            let mut l = out.lines().map(str::trim);
            let (top, common) = (l.next()?.to_string(), l.next()?.to_string());
            let branch = git(&top, &["symbolic-ref", "--quiet", "--short", "HEAD"])
                .map(|b| b.trim().to_string())
                .unwrap_or_default();
            (top, common, None, branch)
        }
    };
    if top.is_empty() {
        return None;
    }
    let path = crate::moves::resolved(&top);
    if rlord_tree(&path) {
        return None;
    }
    let repo = rlord_core::git::main_repo_of_common(&common, cwd);
    Some(Resolved {
        path,
        branch,
        repo,
        head,
    })
}

/// The branch and commit checked out at `top` (one git call; two when
/// there is no commit yet).
fn read_head(git: &Git<'_>, top: &str) -> (String, Option<String>) {
    match git(top, &["rev-parse", "HEAD", "--symbolic-full-name", "HEAD"]) {
        Some(out) => {
            let mut l = out.lines().map(str::trim);
            let head = l.next().map(str::to_string);
            (l.next().map(branch_of).unwrap_or_default(), head)
        }
        None => (
            git(top, &["symbolic-ref", "--quiet", "--short", "HEAD"])
                .map(|b| b.trim().to_string())
                .unwrap_or_default(),
            None,
        ),
    }
}

/// `refs/heads/x` is branch `x`; anything else (`HEAD`: detached) none.
fn branch_of(full: &str) -> String {
    full.strip_prefix("refs/heads/").unwrap_or("").to_string()
}

/// Whether folder `p` is in a git checkout: a `.git` at or above it (a
/// stat per level, no git).
fn in_checkout(p: &str) -> bool {
    Path::new(p).ancestors().any(|a| a.join(".git").exists())
}

/// Whether `p` is in one of rlord's own read-only trees (`repo_latest`).
fn rlord_tree(p: &str) -> bool {
    Path::new(p)
        .components()
        .any(|c| c.as_os_str() == rlord_core::latest::TREE_NAME)
}

/// What a hook says about where its session works (`saw`): its `cwd`,
/// and for Codex a shell call's own `workdir` (relative to `cwd`) when the
/// payload has one. `owned`: holds the resolved `workdir`. None when it
/// says nothing usable.
pub(crate) fn hook_seen<'a>(
    agent: &str,
    event: &str,
    payload: &'a serde_json::Value,
    owned: &'a mut String,
) -> Option<HookSeen<'a>> {
    let cwd = payload["cwd"].as_str().filter(|c| c.starts_with('/'))?;
    let workdir = (agent == rlord_core::agents::Agent::Codex.name())
        .then(|| payload["workdir"].as_str())
        .flatten()
        .filter(|w| !w.is_empty());
    let workdir = match workdir {
        Some(w) if w.starts_with('/') => Some(w),
        Some(w) => {
            *owned = Path::new(cwd).join(w).to_string_lossy().into_owned();
            Some(owned.as_str())
        }
        None => None,
    };
    Some(HookSeen {
        cwd,
        workdir,
        turn_end: matches!(event, "Stop" | "StopFailure"),
    })
}

/// The longest `path` and `branch` `note_workspace` takes, and the most of
/// its `why` kept.
const PATH_MAX: usize = 1024;
const BRANCH_MAX: usize = 200;
const WHY_MAX: usize = 200;

/// What `note_workspace` records: a place, and the reason given.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Noted {
    pub place: Resolved,
    pub why: Option<String>,
}

/// `note_workspace`'s arguments checked, in plain code, before anything is
/// stored: `path` absolute after `~`, a directory, at most `PATH_MAX`
/// bytes, no control characters, reduced to its checkout's top folder (as
/// given when it isn't in a repo); git decides the branch: the one checked
/// out there is recorded, and a `branch` that differs is refused (a branch
/// not checked out there is never recorded); `why` one line, clipped.
pub(crate) fn check_workspace(git: &Git<'_>, args: &serde_json::Value) -> anyhow::Result<Noted> {
    use anyhow::bail;
    let control = |t: &str| t.chars().any(char::is_control);
    let Some(raw) = args["path"]
        .as_str()
        .map(str::trim)
        .filter(|p| !p.is_empty())
    else {
        bail!("note_workspace: `path` is required");
    };
    if raw.len() > PATH_MAX || control(raw) {
        bail!("note_workspace: `path` must be one folder path of at most {PATH_MAX} bytes");
    }
    let path = rlord_core::config::expand_tilde(raw);
    if !path.starts_with('/') {
        bail!("note_workspace: `path` must be absolute (or start with ~)");
    }
    let real = std::fs::canonicalize(&path)
        .ok()
        .filter(|p| p.is_dir())
        .map(|p| p.to_string_lossy().into_owned());
    let Some(real) = real else {
        bail!("note_workspace: {path} is not a folder");
    };
    if rlord_tree(&real) {
        bail!("note_workspace: {path} is rlord's own read-only tree, not a workspace");
    }
    let branch = args["branch"]
        .as_str()
        .map(str::trim)
        .filter(|b| !b.is_empty());
    if let Some(b) = branch {
        if b.chars().count() > BRANCH_MAX || control(b) {
            bail!("note_workspace: `branch` must be one branch name of at most {BRANCH_MAX} characters");
        }
    }
    let why = args["why"]
        .as_str()
        .and_then(|w| w.lines().map(str::trim).find(|l| !l.is_empty()))
        .map(|w| {
            let w: String = w.chars().filter(|c| !c.is_control()).collect();
            rlord_core::agents::transcript::clip(&w, WHY_MAX)
        });
    let Some(here) = look(git, &real) else {
        if branch.is_some() {
            bail!("note_workspace: {real} isn't in a git repo, so it has no branch");
        }
        let place = Resolved {
            path: real,
            branch: String::new(),
            repo: None,
            head: None,
        };
        return Ok(Noted { place, why });
    };
    if let Some(b) = branch.filter(|b| *b != here.branch) {
        bail!(
            "note_workspace: {} has {} checked out, not `{b}`: check out `{b}` there first, \
             or leave `branch` out",
            here.path,
            if here.branch.is_empty() {
                "a detached HEAD".to_string()
            } else {
                format!("`{}`", here.branch)
            }
        );
    }
    Ok(Noted { place: here, why })
}

/// `note_workspace` for session `me` (never an overlord): checked
/// (`check_workspace`, git outside the DB lock), then noted as its own.
pub(crate) fn note_workspace(
    d: &Daemon,
    me: &rlord_core::types::Session,
    args: &serde_json::Value,
) -> anyhow::Result<serde_json::Value> {
    if crate::overlord::overlords_at(&me.role, &me.project_path) {
        anyhow::bail!("note_workspace: not for the overlord");
    }
    let n = check_workspace(&crate::recheck::git_read, args)?;
    let now = rlord_core::types::now_ms();
    let db = d.db();
    let p = &n.place;
    db.note_place(
        &me.id,
        &PlaceSeen {
            path: &p.path,
            branch: &p.branch,
            repo_path: p.repo.as_deref(),
            head: p.head.as_deref(),
            source: "tool",
            why: n.why.as_deref(),
        },
        now,
    )?;
    drop(db);
    d.changed();
    Ok(serde_json::json!({
        "noted": {"path": p.path, "branch": p.branch, "repo": p.repo},
    }))
}

/// A place as `session.get` shows it (`gone`: added by the caller, outside
/// the DB lock).
pub(crate) fn place_json(p: &rlord_core::db::PlaceRow) -> serde_json::Value {
    serde_json::json!({
        "path": p.path, "branch": p.branch, "repo": p.repo_path,
        "first_seen": p.first_seen, "last_seen": p.last_seen, "count": p.count,
        "source": p.source, "why": p.why,
    })
}

/// A list row's `place`: its newest place, only when that isn't the row's
/// own folder and branch (any branch, when the row names none); `more`:
/// how many earlier ones it has.
pub(crate) fn list_place(
    s: &rlord_core::types::Session,
    p: &rlord_core::db::LatestPlace,
) -> Option<serde_json::Value> {
    let top = s
        .workspace_path
        .as_deref()
        .or(s.repo_path.as_deref())
        .unwrap_or(&s.project_path);
    // (No branch on the row, e.g. a session in a repo's main checkout
    // with no worktree of its own: any branch at its folder is its own.)
    let same = p.path == top && s.branch.as_deref().is_none_or(|b| b == p.branch);
    (!same).then(|| {
        serde_json::json!({"path": p.path, "branch": p.branch, "more": p.count.saturating_sub(1)})
    })
}

/// "path (branch)", or the path alone when it has none.
pub(crate) fn label(path: &str, branch: &str) -> String {
    if branch.is_empty() {
        path.to_string()
    } else {
        format!("{path} ({branch})")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::cell::RefCell;
    use std::process::Command;

    fn sh(dir: &Path, args: &[&str]) {
        let ok = Command::new("git")
            .args(["-c", "user.email=t@t", "-c", "user.name=t"])
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap()
            .status
            .success();
        assert!(ok, "git {args:?}");
    }

    /// A repo with one commit on `main`, and a worktree `wt` on `feat`.
    fn repo() -> (tempfile::TempDir, String, String) {
        let t = tempfile::tempdir().unwrap();
        let r = t.path().join("repo");
        std::fs::create_dir_all(r.join("src")).unwrap();
        sh(&r, &["init", "-q", "-b", "main"]);
        sh(&r, &["commit", "-q", "--allow-empty", "-m", "one"]);
        sh(&r, &["worktree", "add", "-q", "../wt", "-b", "feat"]);
        let r = crate::moves::resolved(&r.to_string_lossy());
        let wt = crate::moves::resolved(&t.path().join("wt").to_string_lossy());
        (t, r, wt)
    }

    fn real_git(dir: &str, args: &[&str]) -> Option<String> {
        let o = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .output()
            .ok()?;
        o.status
            .success()
            .then(|| String::from_utf8_lossy(&o.stdout).trim().to_string())
    }

    fn seen(id: &str, cwd: &str) -> Seen {
        Seen {
            id: id.into(),
            cwd: cwd.into(),
            source: "hook",
            stop: false,
            check: None,
        }
    }

    #[test]
    fn the_same_folder_queues_nothing_and_a_change_once() {
        let (p, rx) = Places::with_queue(4);
        p.saw_folder("s", "/a", false);
        p.saw_folder("s", "/a", false);
        p.saw_folder("s", "/a", false);
        assert_eq!(rx.try_iter().count(), 1);
        p.saw_folder("s", "/b", false);
        assert_eq!(rx.try_recv().unwrap().cwd, "/b");
        // A turn's end looks again, the folder unchanged.
        p.saw_folder("s", "/b", true);
        assert_eq!(rx.try_recv().unwrap().source, "stop");
        // Relative or empty: nothing.
        p.saw_folder("s", "rel", false);
        p.saw_folder("s", "", false);
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn a_full_queue_leaves_the_map_as_it_was() {
        let (p, rx) = Places::with_queue(1);
        p.saw_folder("s", "/a", false);
        p.saw_folder("s", "/b", false); // full: dropped
        assert_eq!(p.last_of("s").as_deref(), Some("/a"));
        rx.try_recv().unwrap();
        p.saw_folder("s", "/b", false); // the next hook tries again
        assert_eq!(rx.try_recv().unwrap().cwd, "/b");
        assert_eq!(p.last_of("s").as_deref(), Some("/b"));
    }

    #[test]
    fn a_stop_looks_where_it_last_was_and_forgets_it() {
        let (p, rx) = Places::with_queue(4);
        p.stopped("s", "/home");
        let s = rx.try_recv().unwrap();
        assert_eq!((s.cwd.as_str(), s.stop), ("/home", true));
        p.saw_folder("s", "/a", false);
        rx.try_recv().unwrap();
        p.stopped("s", "/home");
        assert_eq!(rx.try_recv().unwrap().cwd, "/a");
        assert_eq!(p.last_of("s"), None);
    }

    #[test]
    fn a_subfolder_is_its_checkout_and_outside_git_is_nothing() {
        let (t, r, wt) = repo();
        let calls = RefCell::new(0);
        let git = |d: &str, a: &[&str]| {
            *calls.borrow_mut() += 1;
            real_git(d, a)
        };
        let stamp = crate::recheck::git_stamp;
        let mut w = Worker::new(&git, &stamp);
        let p = w.resolve(&format!("{r}/src")).unwrap();
        assert_eq!((p.path.as_str(), p.branch.as_str()), (r.as_str(), "main"));
        assert_eq!(p.repo.as_deref(), Some(r.as_str()));
        assert!(p.head.is_some());
        assert_eq!(*calls.borrow(), 1, "one git call for a first look");
        let p = w.resolve(&wt).unwrap();
        assert_eq!((p.path.as_str(), p.branch.as_str()), (wt.as_str(), "feat"));
        assert_eq!(p.repo.as_deref(), Some(r.as_str()), "the main repo");
        // Outside git: nothing, and asked once.
        let plain = t.path().join("plain");
        std::fs::create_dir(&plain).unwrap();
        let plain = plain.to_string_lossy().into_owned();
        let n = *calls.borrow();
        assert_eq!(w.resolve(&plain), None);
        assert_eq!(w.resolve(&plain), None);
        assert!(*calls.borrow() - n <= 2, "cached");
        // rlord's own trees: nothing, no git.
        let tree = format!("{r}/.worktrees/{}", rlord_core::latest::TREE_NAME);
        std::fs::create_dir_all(&tree).unwrap();
        let n = *calls.borrow();
        assert_eq!(w.resolve(&tree), None);
        assert_eq!(*calls.borrow(), n);
        // Gone: nothing.
        assert_eq!(w.resolve("/nonexistent/rlord/x"), None);
    }

    /// "Not a repo" isn't kept for ever: a folder that becomes one is seen.
    #[test]
    fn a_folder_that_becomes_a_repo_is_seen() {
        let t = tempfile::tempdir().unwrap();
        let dir = crate::moves::resolved(&t.path().to_string_lossy());
        let stamp = crate::recheck::git_stamp;
        let mut w = Worker::new(&real_git, &stamp);
        assert_eq!(w.resolve(&dir), None);
        sh(Path::new(&dir), &["init", "-q", "-b", "main"]);
        sh(
            Path::new(&dir),
            &["commit", "-q", "--allow-empty", "-m", "one"],
        );
        assert_eq!(w.resolve(&dir), None, "within the minute: as it was");
        w.not_a_repo_for = Duration::ZERO;
        assert_eq!(w.resolve(&dir).unwrap().branch, "main");
    }

    #[test]
    fn an_unchanged_checkout_runs_no_git_and_a_branch_switch_is_seen() {
        let (_t, r, _wt) = repo();
        let calls = RefCell::new(0);
        let git = |d: &str, a: &[&str]| {
            *calls.borrow_mut() += 1;
            real_git(d, a)
        };
        let stamp = crate::recheck::git_stamp;
        let mut w = Worker::new(&git, &stamp);
        assert_eq!(w.resolve(&r).unwrap().branch, "main");
        let n = *calls.borrow();
        assert_eq!(w.resolve(&r).unwrap().branch, "main");
        assert_eq!(*calls.borrow(), n, "logs/HEAD unchanged: no git");
        // A branch switch with no `cd`.
        std::thread::sleep(Duration::from_millis(20));
        sh(Path::new(&r), &["checkout", "-q", "-b", "other"]);
        assert_eq!(w.resolve(&r).unwrap().branch, "other");
        assert_eq!(*calls.borrow(), n + 1);
        // Detached: no branch.
        std::thread::sleep(Duration::from_millis(20));
        sh(Path::new(&r), &["checkout", "-q", "--detach"]);
        assert_eq!(w.resolve(&r).unwrap().branch, "");
    }

    #[test]
    fn the_same_place_again_is_not_written_and_a_session_waits_its_turn() {
        let (_t, r, wt) = repo();
        let git = real_git;
        let stamp = crate::recheck::git_stamp;
        let mut w = Worker::new(&git, &stamp);
        let look = |id: &str, cwd: &str| Seen {
            source: "stop",
            ..seen(id, cwd)
        };
        assert!(w.take(&seen("s", &r)).is_some());
        assert!(
            w.take(&look("s", &format!("{r}/src"))).is_none(),
            "a look of the same place"
        );
        // A change the hooks saw is written even so (a tool may have
        // written another place meanwhile).
        assert!(w.take(&seen("s", &r)).is_some());
        assert!(w.take(&seen("s", &wt)).is_some());
        assert!(w.take(&seen("s", &r)).is_some(), "A, B, A: A again");
        // A stop is written once more and forgotten.
        let stop = Seen {
            stop: true,
            ..look("s", &r)
        };
        assert!(w.take(&stop).is_none(), "unchanged since just now");
        assert!(w.take(&seen("s", &r)).is_some(), "forgotten at the stop");
        // At most once per session every INTERVAL; latest wins.
        let mut pending = HashMap::new();
        queue(&mut pending, seen("a", "/1"));
        queue(&mut pending, seen("a", "/2"));
        let due = w.due(&mut pending);
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].cwd, "/2");
        queue(&mut pending, seen("a", "/3"));
        queue(&mut pending, seen("b", "/x"));
        let due = w.due(&mut pending);
        assert_eq!(due.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["b"]);
        assert!(pending.contains_key("a"), "a waits");
        assert!(w.next_due(&pending).unwrap() > Duration::from_secs(3));
    }

    #[test]
    fn note_workspace_checks_what_it_is_given() {
        let (t, r, wt) = repo();
        let check = |a: serde_json::Value| check_workspace(&real_git, &a);
        // Refused: missing, relative, not a folder, too long, control
        // characters, rlord's own tree.
        for bad in [
            json!({}),
            json!({"path": "rel/x"}),
            json!({"path": "/nonexistent/rlord/x"}),
            json!({"path": format!("/{}", "a".repeat(PATH_MAX))}),
            json!({"path": format!("{r}\n/etc")}),
            json!({"path": r, "branch": "a\u{7}b"}),
            json!({"path": r, "branch": "b".repeat(BRANCH_MAX + 1)}),
        ] {
            assert!(check(bad.clone()).is_err(), "{bad}");
        }
        // A subfolder: its checkout's top, on the branch checked out.
        let n = check(json!({"path": format!("{r}/src")})).unwrap();
        assert_eq!(
            (n.place.path.as_str(), n.place.branch.as_str()),
            (r.as_str(), "main")
        );
        assert_eq!(n.place.repo.as_deref(), Some(r.as_str()));
        // Git decides: a branch not checked out there is refused, even one
        // the repo has.
        let e = check(json!({"path": wt, "branch": "main"})).unwrap_err();
        assert!(
            e.to_string().contains("has `feat` checked out, not `main`"),
            "{e}"
        );
        assert!(check(json!({"path": wt, "branch": "nope"})).is_err());
        // The one checked out: fine.
        let n = check(json!({"path": wt, "branch": "feat"})).unwrap();
        assert_eq!(n.place.branch, "feat");
        // Outside git: kept as given, no branch.
        let plain = t.path().join("plain");
        std::fs::create_dir(&plain).unwrap();
        let n = check(json!({"path": plain, "why": format!("{}\nmore", "w".repeat(300))})).unwrap();
        assert_eq!(n.place.branch, "");
        assert_eq!(n.place.repo, None);
        assert!(n.why.unwrap().chars().count() <= WHY_MAX + 1);
        assert!(check(json!({"path": plain, "branch": "x"})).is_err());
    }

    #[test]
    fn a_hook_names_its_folder() {
        let mut o = String::new();
        let p = json!({"cwd": "/r/a", "workdir": "sub", "tool_name": "shell"});
        let h = hook_seen("claude", "PostToolUse", &p, &mut o).unwrap();
        assert_eq!((h.cwd, h.workdir), ("/r/a", None));
        let h = hook_seen("codex", "PostToolUse", &p, &mut o).unwrap();
        assert_eq!(h.workdir, Some("/r/a/sub"));
        let mut o = String::new();
        let p = json!({"cwd": "/r/a", "workdir": "/r/b"});
        assert_eq!(
            hook_seen("codex", "Stop", &p, &mut o).unwrap().workdir,
            Some("/r/b")
        );
        let p = json!({"cwd": "/r"});
        let h = hook_seen("codex", "Stop", &p, &mut o).unwrap();
        assert!(h.turn_end && h.workdir.is_none());
        assert_eq!(
            hook_seen("claude", "Stop", &json!({"cwd": "rel"}), &mut o),
            None
        );
    }

    /// Codex: the shell calls' `workdir` and the thread's `cwd` (in every
    /// other hook) don't take turns being its place, in either order
    /// within a turn. Its own folder comes back only when its `cwd`
    /// changes.
    #[test]
    fn codex_does_not_flip_between_workdir_and_cwd() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("r");
        std::fs::create_dir_all(root.join(".git")).unwrap();
        std::fs::create_dir_all(root.join("wt")).unwrap();
        let r = root.to_string_lossy().into_owned();
        let wt = root.join("wt").to_string_lossy().into_owned();
        let q = t.path().join("q").to_string_lossy().into_owned();
        let (p, rx) = Places::with_queue(64);
        let saw = |cwd: &str, workdir: Option<&str>, end: bool| {
            let h = HookSeen {
                cwd,
                workdir,
                turn_end: end,
            };
            p.saw("s", &h, None)
        };
        let places = |rx: &Receiver<Seen>| -> Vec<(String, &'static str)> {
            rx.try_iter().map(|s| (s.cwd, s.source)).collect()
        };
        saw(&r, None, false); // the first prompt
        for turn in 0..4 {
            saw(&r, None, false); // prompt
            if turn % 2 == 0 {
                saw(&r, None, false); // apply_patch, then
                saw(&r, Some(&wt), false); // shell in the worktree
            } else {
                saw(&r, Some(&wt), false); // shell, then
                saw(&r, None, false); // apply_patch
            }
            saw(&r, None, true); // Stop
        }
        assert_eq!(
            places(&rx),
            [
                (r.clone(), "look"),
                (wt.clone(), "hook"),
                (wt.clone(), "stop"),
                (wt.clone(), "stop"),
                (wt.clone(), "stop"),
                (wt.clone(), "stop"),
            ],
            "one change, then a look per turn's end at the same place"
        );
        // Its own folder changed: that, whatever the workdir was.
        saw(&q, None, false);
        assert_eq!(places(&rx), [(q, "hook")]);
    }

    /// The hook's pane goes along only with a changed place (the worker
    /// compares it, outside every lock): a repeat costs no tmux call; a
    /// refused one is forgotten, so the next hook queues it again.
    #[test]
    fn the_pane_check_goes_only_with_a_change() {
        let (p, rx) = Places::with_queue(8);
        let h = HookSeen {
            cwd: "/a",
            workdir: None,
            turn_end: false,
        };
        let c = PaneCheck {
            session: "rlord_s".into(),
            pane: "%1".into(),
        };
        p.saw("s", &h, Some(&c));
        p.saw("s", &h, Some(&c));
        let got: Vec<Seen> = rx.try_iter().collect();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].check.as_ref(), Some(&c));
        // A turn's end at the same place: a look, no pane to check.
        p.saw(
            "s",
            &HookSeen {
                turn_end: true,
                ..h
            },
            Some(&c),
        );
        assert_eq!(rx.try_recv().unwrap().check, None);
        p.forget("s");
        p.saw("s", &h, Some(&c));
        assert_eq!(rx.try_recv().unwrap().check.as_ref(), Some(&c));
    }

    /// A Codex `workdir` outside any checkout is ignored: the place stays
    /// the checkout it was, and turn-end looks keep using it.
    #[test]
    fn a_workdir_outside_any_checkout_is_ignored() {
        let t = tempfile::tempdir().unwrap();
        let repo = t.path().join("r");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::create_dir_all(repo.join("wt")).unwrap();
        let plain = t.path().join("tmp");
        std::fs::create_dir_all(&plain).unwrap();
        let (r, wt, plain) = (
            repo.to_string_lossy().into_owned(),
            repo.join("wt").to_string_lossy().into_owned(),
            plain.to_string_lossy().into_owned(),
        );
        let (p, rx) = Places::with_queue(8);
        let saw = |workdir: Option<&str>, end: bool| {
            let h = HookSeen {
                cwd: &r,
                workdir,
                turn_end: end,
            };
            p.saw("s", &h, None)
        };
        saw(Some(&wt), false);
        saw(Some(&plain), false);
        saw(None, true);
        let got: Vec<String> = rx.try_iter().map(|s| s.cwd).collect();
        assert_eq!(got, [wt.clone(), wt]);
    }
}
