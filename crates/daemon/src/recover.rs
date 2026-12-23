//! A session outlives its folder. When the worktree a session lives in is
//! removed, the session row, its conversation id and its folder history
//! stay; this module offers the ways back and carries one out, by plain
//! code (git and the disk; no AI):
//!
//! - `conversation`: a Claude conversation filed under another folder that
//!   is there (rlord missed a move): continue there, as a restart would;
//! - `worked`: the newest place it worked in (`places`) that is there, a
//!   checkout of its own repo other than the main one: continue there;
//! - `recreate`: the worktree put back at the same path on its branch (or,
//!   when that one can't be, the newest branch its history names that
//!   exists and is checked out nowhere);
//! - `recreate_new`: its branch is gone too: a new one of the same name at
//!   the same path, from the commit last seen there or the repo's base;
//! - `checkout`: its branch is checked out in another folder: continue
//!   there;
//! - `main`: continue in the repo's main checkout;
//! - `path`: continue in a folder the user names;
//! - `archive`: keep it, out of the list (`session.archive`, not here).
//!
//! The default is the first offered, in that order but `checkout` before
//! `recreate`: the last place it worked in wins over putting the old path
//! back (the user's choice). Another path moves the conversation where
//! its agent looks for it: a
//! Claude transcript is copied (never moved or deleted:
//! `claude::relocate`), a Codex thread resumes by id in the new folder,
//! and an OpenCode session can't go elsewhere (its server keeps the
//! folder). (Rules: "Sessions that change folder" in
//! `docs/architecture.md`.)
//!
//! `options` is read-only (`session.get`'s `folder_recovery`); `plan`
//! does the slow part outside the DB lock (git, the copy) and `commit`
//! records it under the lock only if the row is still as planned (else
//! `undo` removes the worktree this call made).

use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use serde_json::{json, Value};

use rlord_core::agents::{claude, Agent};
use rlord_core::db::{Db, FolderRow, PlaceRow};
use rlord_core::git;
use rlord_core::latest::{self, AskRemote, GitEnv};
use rlord_core::types::{Session, Status};

use crate::methods::refuse_overlord;
use crate::moves::{self, place_of, resolved, Place};

/// One way back (`options`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum How {
    Conversation,
    Worked,
    Recreate,
    RecreateNew,
    Checkout,
    Main,
    Path,
    Archive,
}

impl How {
    pub fn name(self) -> &'static str {
        match self {
            How::Conversation => "conversation",
            How::Worked => "worked",
            How::Recreate => "recreate",
            How::RecreateNew => "recreate_new",
            How::Checkout => "checkout",
            How::Main => "main",
            How::Path => "path",
            How::Archive => "archive",
        }
    }

    pub fn parse(s: &str) -> Option<How> {
        [
            How::Conversation,
            How::Worked,
            How::Recreate,
            How::RecreateNew,
            How::Checkout,
            How::Main,
            How::Path,
            How::Archive,
        ]
        .into_iter()
        .find(|h| h.name() == s)
    }

    /// Whether it puts the session in another folder (its conversation
    /// has to follow).
    fn elsewhere(self) -> bool {
        matches!(
            self,
            How::Conversation | How::Worked | How::Checkout | How::Main | How::Path
        )
    }
}

/// What a recovery knows of where the session has been: its places
/// (`Db::places_of`, newest first) and its folder rows (`Db::folders_of`).
/// Empty: the options are as they were before rlord kept places.
#[derive(Debug, Clone, Default)]
pub struct History {
    pub places: Vec<PlaceRow>,
    pub folders: Vec<FolderRow>,
    /// The folders other live (not archived) sessions call home
    /// (`Db::homes_except`), resolved once (`History::new`): never a place
    /// to move this one into unasked.
    pub homes: Vec<String>,
}

impl History {
    /// A history with the other sessions' `homes` resolved (symlinks,
    /// `..`) once here, not at every look.
    pub fn new(places: Vec<PlaceRow>, folders: Vec<FolderRow>, homes: Vec<String>) -> Self {
        let mut homes: Vec<String> = homes.iter().map(|h| resolved(h)).collect();
        homes.sort();
        homes.dedup();
        History {
            places,
            folders,
            homes,
        }
    }

    /// Whether folder `p` is another session's home, or holds one (its
    /// worktree). `homes` are resolved already.
    fn occupied(&self, p: &str) -> bool {
        let p = resolved(p);
        let under = format!("{}/", p.trim_end_matches('/'));
        self.homes.iter().any(|h| *h == p || h.starts_with(&under))
    }
}

/// How many of the history's branches a recovery asks git about.
const BRANCHES_TRIED: usize = 8;

/// The folder a recovery is about: the row's, when it is gone; else, for a
/// Claude session, the folder its conversation is filed under when that
/// one is gone (rlord missed a move). None: nothing to recover.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub folder: String,
    /// The branch it was on there (its folder history, the row, or the
    /// transcript), if known.
    pub branch: Option<String>,
    /// The last commit seen there (its folder history).
    pub head: Option<String>,
    /// The first commit seen there (its folder history): `head` differs
    /// when its checkout moved (commits made there).
    pub first_head: Option<String>,
    /// A Claude conversation filed under another folder that is there
    /// (the row's is gone): where a restart would follow it.
    pub conversation_at: Option<String>,
}

/// Session `s`'s `Target`. `open`: its current folder-history row;
/// `stored`: its transcript path; `projects`: Claude's projects
/// directory. Reads the disk (a stat; for Claude, its transcripts).
pub fn target(
    s: &Session,
    stored: Option<&str>,
    projects: &Path,
    open: Option<&FolderRow>,
) -> Option<Target> {
    if crate::overlord::is_overlord_role(&s.role) {
        return None;
    }
    let open = open.filter(|o| o.to.is_none() && o.path == s.project_path);
    // (Its Claude conversation, as a restart finds it.)
    let conv = (s.agent == Agent::Claude.name() && s.agent_session_trust != "scavenged")
        .then_some(s.agent_session.as_deref())
        .flatten()
        .and_then(|id| moves::find_conversation(projects, id, stored));
    if !Path::new(&s.project_path).is_dir() {
        let conversation_at = conv
            .as_ref()
            .and_then(|(_, f)| f.clone())
            .filter(|f| Path::new(f).is_dir() && resolved(f) != resolved(&s.project_path));
        return Some(Target {
            folder: s.project_path.clone(),
            branch: open
                .and_then(|o| o.branch.clone())
                .or_else(|| s.branch.clone()),
            head: open.and_then(|o| o.head.clone()),
            first_head: open.and_then(|o| o.first_head.clone()),
            conversation_at,
        });
    }
    let (t, folder) = conv?;
    let folder = folder?;
    if Path::new(&folder).is_dir() || resolved(&folder) == resolved(&s.project_path) {
        return None;
    }
    Some(Target {
        branch: moves::branch_in(&t, &folder),
        folder,
        head: None,
        first_head: None,
        conversation_at: None,
    })
}

/// Whether `session.move {path}` without `how` is a recovery (`how:
/// "path"`: the conversation goes with it) rather than the plain repoint:
/// session `s` has something to recover (`target`) and its conversation
/// isn't already filed under `path` (Claude: its transcript there, or no
/// conversation on disk at all, which the plain repoint handles too). The
/// CLI's `rlord move <s> <path>` and the overlord's `move_session` both
/// go through this, so they agree.
pub fn path_is_recovery(
    s: &Session,
    stored: Option<&str>,
    projects: &Path,
    open: Option<&FolderRow>,
    path: &str,
) -> bool {
    if target(s, stored, projects, open).is_none() {
        return false;
    }
    if Agent::parse(&s.agent) != Some(Agent::Claude) {
        return true;
    }
    let p = resolved(path);
    let id = s
        .agent_session
        .as_deref()
        .filter(|_| s.agent_session_trust != "scavenged");
    match id.and_then(|id| moves::find_conversation(projects, id, stored)) {
        None => false,
        Some((t, f)) => {
            let here = f.as_deref().is_some_and(|f| resolved(f) == p)
                || t.parent() == Some(projects.join(claude::project_slug(&p)).as_path());
            !here
        }
    }
}

/// One option as offered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Opt {
    pub how: How,
    /// The modal's line: what it does, in a few words.
    pub note: String,
    /// The folder it goes to (another path: `checkout`, `main`).
    pub to: Option<String>,
    /// `recreate_new`: the commit the new branch starts at.
    pub start: Option<String>,
    /// The branch it goes back to (`recreate`) or was last seen on there
    /// (`worked`), when known.
    pub branch: Option<String>,
    /// An automatic restart may take it unasked (`Recovery::auto`): back
    /// to where the session itself was, on its own branch or a place it
    /// clearly worked in, never into another session's folder. Never
    /// `recreate_new` (a new branch), `main` or `path` (the user's call).
    pub auto: bool,
}

/// The ways back for a `Target`, worked out from git.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recovery {
    pub target: Target,
    pub repo: Option<String>,
    /// The repo's base branch (`main`), when it can be told.
    pub base: Option<String>,
    /// Its own commits are in the base already (`merged_rule`).
    pub merged: bool,
    /// Its worktree's registration is locked (a drive not mounted?): it
    /// isn't put back.
    pub locked: bool,
    /// In order; the first is the default (never `archive`).
    pub options: Vec<Opt>,
}

/// The main repo of `t`: the row's, when it is there; else that of the
/// nearest existing folder above the gone one (a worktree under
/// `<repo>/.worktrees/` finds its repo that way).
fn repo_of(s: &Session, t: &Target) -> Option<String> {
    if let Some(r) = s.repo_path.as_deref().filter(|r| Path::new(r).is_dir()) {
        return Some(r.to_string());
    }
    Path::new(&t.folder)
        .ancestors()
        .skip(1)
        .find(|a| a.is_dir())
        .and_then(|a| git::main_repo_root(&a.to_string_lossy()))
}

/// The repo's base branch and its newest commit (the remote's copy when
/// there is one, else the local branch). No network.
fn base_of(repo: &str) -> Option<(String, String)> {
    let env = GitEnv::default();
    let rp = Path::new(repo);
    let remote = latest::remote_of(&env, rp).ok().and_then(|r| r.ok());
    let mut failed = false;
    let (name, _) = latest::default_branch(
        &env,
        &env,
        rp,
        remote.as_deref(),
        None,
        false,
        AskRemote::Never,
        &mut failed,
    )
    .ok()?;
    let commit = remote
        .as_deref()
        .and_then(|r| latest::commit_of(&env, rp, &format!("refs/remotes/{r}/{name}")))
        .or_else(|| latest::commit_of(&env, rp, &format!("refs/heads/{name}")))?;
    Some((name, commit))
}

/// Whether branch `b` had commits made on it (its reflog has a
/// `commit…` entry): "merged" is said only of a branch with work of its
/// own, never of one that was only created (its tip is the base's
/// already). No reflog (git can't say): no.
fn made_commits(env: &GitEnv, repo: &Path, b: &str) -> bool {
    let r = format!("refs/heads/{b}");
    latest::run(
        env,
        repo,
        &["reflog", "show", "--format=%gs", &r],
        latest::PLUMBING,
    )
    .ok()
    .filter(|o| o.ok)
    .is_some_and(|o| o.stdout.lines().any(|l| l.starts_with("commit")))
}

/// Which agents can go to another folder: Claude (its transcript is
/// copied) and Codex (resumed by id). Not OpenCode: its server keeps the
/// session's folder.
fn can_move(agent: &str) -> bool {
    matches!(Agent::parse(agent), Some(Agent::Claude | Agent::Codex))
}

/// The ways back for session `s` and its `Target` (git; never under the
/// DB lock), with what its `History` adds: the place it last worked in
/// (`worked`), and its newest branch that can be put back (`recreate`).
pub fn recovery(s: &Session, t: Target, h: &History) -> Recovery {
    let mut out = Recovery {
        repo: repo_of(s, &t),
        base: None,
        merged: false,
        locked: false,
        options: Vec::new(),
        target: t,
    };
    let movable = can_move(&s.agent);
    let t = &out.target;
    let folder = Path::new(&t.folder);
    let tilde = rlord_core::config::contract_tilde;
    // (Its conversation is in a folder that is there: follow it, as a
    // restart would; the default.)
    let conversation = t.conversation_at.as_ref().map(|f| Opt {
        how: How::Conversation,
        note: format!("its conversation is in {}: continue there", tilde(f)),
        to: Some(f.clone()),
        start: None,
        branch: None,
        auto: true,
    });
    let mut worked = None;
    let mut recreate = None;
    let mut checkout = None;
    let mut recreate_new = None;
    let mut main = None;
    if let Some(repo) = out.repo.clone() {
        let env = GitEnv::default();
        let rp = Path::new(&repo);
        let base = base_of(&repo);
        out.base = base.as_ref().map(|(n, _)| n.clone());
        // (Locked: not put back, never forced; it may be on a drive that
        // isn't mounted.)
        out.locked = git::worktree_locked(&repo, folder);
        if movable {
            // (Taken unasked only on a clear sign it worked there: seen
            // there twice, said so itself, or on its own branch.)
            worked = last_worked(&repo, &t.folder, h).map(|p| Opt {
                how: How::Worked,
                note: match p.branch.as_str() {
                    "" => format!("it last worked in {}: continue there", tilde(&p.path)),
                    b => format!(
                        "it last worked in {} on {b}: continue there",
                        tilde(&p.path)
                    ),
                },
                to: Some(p.path.clone()),
                start: None,
                branch: Some(p.branch.clone()).filter(|b| !b.is_empty()),
                auto: worked_auto(p, t.branch.as_deref()),
            });
        }
        match t.branch.as_deref() {
            Some(b) if git::branch_exists(&repo, b) => {
                out.merged = base.as_ref().is_some_and(|(_, c)| {
                    latest::is_ancestor(&env, rp, b, c) && made_commits(&env, rp, b)
                });
                match git::checked_out_elsewhere(&repo, b, folder) {
                    None if out.locked => {}
                    None => {
                        recreate = Some(Opt {
                            how: How::Recreate,
                            note: format!("put the worktree back at {} on {b}", tilde(&t.folder)),
                            to: None,
                            start: None,
                            branch: Some(b.to_string()),
                            // (Its own branch, at its own path.)
                            auto: true,
                        })
                    }
                    Some((at, true)) if movable => {
                        checkout = Some(Opt {
                            how: How::Checkout,
                            note: format!("{b} is checked out at {}: continue there", tilde(&at)),
                            // (Never into another session's folder unasked.)
                            auto: !h.occupied(&at),
                            to: Some(at),
                            start: None,
                            branch: Some(b.to_string()),
                        })
                    }
                    Some(_) => {}
                }
            }
            Some(b) => {
                let head = t
                    .head
                    .as_deref()
                    .and_then(|h| latest::commit_of(&env, rp, h));
                // (Its checkout moved there, from the first commit seen to
                // the last: commits of its own, now in the base.)
                let moved = t.first_head.is_some() && t.first_head != t.head;
                out.merged = match (&head, &base) {
                    (Some(h), Some((_, c))) => moved && latest::is_ancestor(&env, rp, h, c),
                    _ => false,
                };
                let start = match (head, &base) {
                    (Some(h), _) => Some((format!("its last commit {}", latest::short(&h)), h)),
                    (None, Some((n, c))) => {
                        Some((format!("{n} ({})", latest::short(c)), c.clone()))
                    }
                    (None, None) => None,
                };
                if let (Some((from, commit)), false) = (start, out.locked) {
                    recreate_new = Some(Opt {
                        how: How::RecreateNew,
                        note: format!("branch {b} is gone: a new one from {from} at the same path"),
                        to: None,
                        start: Some(commit),
                        branch: Some(b.to_string()),
                        auto: false,
                    });
                }
            }
            None => {}
        }
        // Its own branch can't be put back: the newest branch its history
        // names that exists and is checked out nowhere.
        if recreate.is_none() && !out.locked {
            if let Some(b) = history_branch(&repo, folder, t.branch.as_deref(), h) {
                recreate = Some(Opt {
                    how: How::Recreate,
                    note: format!(
                        "put the worktree back at {} on {b}, the newest branch it worked on",
                        tilde(&t.folder)
                    ),
                    to: None,
                    start: None,
                    branch: Some(b),
                    // (Not its own branch: the user's call.)
                    auto: false,
                });
            }
        }
        if movable && resolved(&repo) != resolved(&t.folder) && Path::new(&repo).is_dir() {
            main = Some(Opt {
                how: How::Main,
                note: format!("continue in the main checkout {}", tilde(&repo)),
                to: Some(repo.clone()),
                start: None,
                branch: None,
                auto: false,
            });
        }
    }
    let path = movable.then(|| Opt {
        how: How::Path,
        note: "continue in another folder".into(),
        to: None,
        start: None,
        branch: None,
        auto: false,
    });
    let archive = Opt {
        how: How::Archive,
        note: "keep it, out of the list".into(),
        to: None,
        start: None,
        branch: None,
        auto: false,
    };
    // (The default first: where its conversation is, else where it last
    // worked, else where its branch is, else its worktree put back, else a
    // new branch at the same path, else another folder. No folder is
    // offered twice.)
    // (No folder twice: a later option for a folder offered already goes,
    // and the one kept may be taken unasked if either could.)
    let mut options: Vec<Opt> = Vec::new();
    for o in [conversation, worked, checkout, recreate, recreate_new]
        .into_iter()
        .flatten()
    {
        add_once(&mut options, o);
    }
    let main = main.filter(|m| {
        let dup = options.iter_mut().find(|o| same_to(o, m));
        dup.map(|o| o.auto |= m.auto).is_none()
    });
    if options.is_empty() {
        options.extend(path);
        options.extend(main);
    } else {
        options.extend(main);
        options.extend(path);
    }
    options.push(archive);
    out.options = options;
    out
}

/// Whether options `a` and `b` go to the same folder.
fn same_to(a: &Opt, b: &Opt) -> bool {
    match (&a.to, &b.to) {
        (Some(x), Some(y)) => resolved(x) == resolved(y),
        _ => false,
    }
}

/// Add `o` to `options` unless one goes to its folder already; then that
/// one may be taken unasked if either could.
fn add_once(options: &mut Vec<Opt>, o: Opt) {
    match options.iter_mut().find(|x| same_to(x, &o)) {
        Some(x) => x.auto |= o.auto,
        None => options.push(o),
    }
}

/// Whether the place `p` it last worked in may be taken unasked: a clear
/// sign it worked there (entered twice, noted by the session itself, or on
/// its own branch `own`), and the branch checked out there now (one git
/// call) still its own branch, or the one recorded there.
fn worked_auto(p: &PlaceRow, own: Option<&str>) -> bool {
    let own = own.filter(|b| !b.is_empty());
    let sign = p.count >= 2
        || p.source == "tool"
        || (!p.branch.is_empty() && own == Some(p.branch.as_str()));
    if !sign {
        return false;
    }
    let now = git::checked_out_branch(&p.path).unwrap_or_default();
    own == Some(now.as_str()) || (!p.branch.is_empty() && now == p.branch)
}

/// The newest place in `h` that is a folder now, a checkout of `repo`
/// other than the main one, not the gone `folder`, and not another live
/// session's home (`History::occupied`). A place noted by the session's
/// own tool counts only this way: same repo. At most a stat per place.
fn last_worked<'a>(repo: &str, folder: &str, h: &'a History) -> Option<&'a PlaceRow> {
    let repo = resolved(repo);
    let gone = resolved(folder);
    h.places.iter().find(|p| {
        let path = resolved(&p.path);
        path != gone
            && path != repo
            && p.repo_path.as_deref().map(resolved).as_deref() == Some(repo.as_str())
            && Path::new(&p.path).is_dir()
            && !h.occupied(&p.path)
    })
}

/// The newest branch in `h` (its places in `repo`, newest first, then its
/// closed folder rows), other than `own`, that `repo` has and that is
/// checked out nowhere but at `folder` (a stale registration there is
/// cleared before the worktree is put back). Two git calls, at most
/// `BRANCHES_TRIED` names.
fn history_branch(repo: &str, folder: &Path, own: Option<&str>, h: &History) -> Option<String> {
    let rr = resolved(repo);
    let same = |r: Option<&str>| r.map(resolved).as_deref() == Some(rr.as_str());
    let mut names: Vec<&str> = Vec::new();
    let from_places = h
        .places
        .iter()
        .filter(|p| same(p.repo_path.as_deref()))
        .map(|p| p.branch.as_str());
    let from_folders = h
        .folders
        .iter()
        .filter(|f| f.to.is_some() && same(f.repo_path.as_deref()))
        .filter_map(|f| f.branch.as_deref());
    for b in from_places.chain(from_folders) {
        if !b.is_empty() && Some(b) != own && !names.contains(&b) {
            names.push(b);
        }
        if names.len() >= BRANCHES_TRIED {
            break;
        }
    }
    if names.is_empty() {
        return None;
    }
    let have = git::branches(repo);
    let skip = resolved(&folder.to_string_lossy());
    let list = latest::worktree_list(&GitEnv::default(), Path::new(repo)).ok()?;
    let busy = |b: &str| {
        list.iter()
            .any(|e| e.branch.as_deref() == Some(b) && resolved(&e.path) != skip)
    };
    names
        .into_iter()
        .find(|b| have.contains(*b) && !busy(b))
        .map(str::to_string)
}

impl Recovery {
    /// The option an automatic restart takes: the first it may take
    /// unasked (`Opt::auto`). None: the dialog's.
    pub fn auto(&self) -> Option<&Opt> {
        self.options.iter().find(|o| o.auto)
    }

    /// `folder_recovery` as `session.get` and the error modal show it.
    pub fn to_json(&self) -> Value {
        let options: Vec<Value> = self
            .options
            .iter()
            .map(|o| json!({"how": o.how.name(), "note": o.note, "to": o.to, "branch": o.branch}))
            .collect();
        let hint = match (&self.base, self.merged) {
            _ if self.locked => Some(format!(
                "its worktree is locked (git worktree unlock {} if the drive is gone for good)",
                self.target.folder
            )),
            (Some(b), true) => Some(format!(
                "its branch is merged into {b}: archive it if the work is done"
            )),
            _ => None,
        };
        json!({
            "folder": self.target.folder,
            "branch": self.target.branch,
            "repo": self.repo,
            "merged": self.merged,
            "default": self.options.first().map(|o| o.how.name()),
            "options": options,
            "hint": hint,
        })
    }
}

/// `folder_recovery` for session `s` (None: its folder is there).
pub fn options(
    s: &Session,
    stored: Option<&str>,
    projects: &Path,
    open: Option<&FolderRow>,
    h: &History,
) -> Option<Value> {
    let t = target(s, stored, projects, open)?;
    Some(recovery(s, t, h).to_json())
}

/// What a recovery made on disk, to undo if it can't be recorded.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Made {
    Nothing,
    /// A worktree on a branch that was there already: removed, branch kept.
    Worktree {
        repo: String,
        dir: PathBuf,
    },
    /// A worktree and its new branch: both removed.
    WorktreeAndBranch {
        repo: String,
        branch: String,
        dir: PathBuf,
    },
}

/// A `session.move {how}` carried out on disk (`plan`), to record
/// (`commit`).
#[derive(Debug)]
pub struct Plan {
    id: String,
    name: String,
    from: String,
    place: Place,
    head: Option<String>,
    how: How,
    by: String,
    made: Made,
    /// Its conversation: `here` (nothing to do), `copied`, or `none`.
    conversation: &'static str,
    /// Its status when planned (it must be the same at commit).
    status: Status,
    /// A Claude transcript moved to: (from, to, copied now), for its
    /// source and read position (a copy kept as it was keeps its own).
    copied: Option<(PathBuf, PathBuf, bool)>,
    /// rlord did it by itself, at a restart (`params.auto`).
    auto: bool,
}

/// `session.move {ref, how, path?, branch?, by?}`: put session `s`
/// (stopped, not an overlord) back in a folder, outside the DB lock:
/// re-check the option against git now, make the worktree or copy the
/// conversation. `open`: its current folder-history row; `stored`: its
/// transcript path; `h`: its history. `branch` (with `recreate`): put the
/// worktree back on that branch, if the repo has it and it is checked out
/// nowhere else.
pub fn plan(
    s: &Session,
    stored: Option<&str>,
    open: Option<&FolderRow>,
    params: &Value,
    projects: &Path,
    h: &History,
) -> Result<Plan> {
    plan_in(
        s,
        stored,
        open,
        params,
        projects,
        h,
        moves::by_of(params)?,
        None,
    )
}

/// `plan`, recorded as moved by `by` (`restart`: an automatic recovery);
/// `known`: the ways back already worked out for this session just now
/// (an automatic restart's), not asked of git again.
#[allow(clippy::too_many_arguments)]
pub(crate) fn plan_in(
    s: &Session,
    stored: Option<&str>,
    open: Option<&FolderRow>,
    params: &Value,
    projects: &Path,
    h: &History,
    by: &str,
    known: Option<Recovery>,
) -> Result<Plan> {
    refuse_overlord(s, "moved")?;
    // (Only rlord's own restart recovers by itself.)
    let auto = by == "restart" && params["auto"] == true;
    let by = by.to_string();
    let how_s = params["how"].as_str().unwrap_or("");
    let Some(how) = How::parse(how_s) else {
        bail!(
            "how: conversation, worked, recreate, recreate_new, checkout, main or path, \
             not {how_s}"
        );
    };
    if how == How::Archive {
        bail!("archive it with session.archive (rlord archive {})", s.name);
    }
    if has_live_pane(s) {
        bail!("{} is running: stop it first", s.name);
    }
    if how.elsewhere() && Agent::parse(&s.agent) == Some(Agent::OpenCode) {
        bail!(
            "{} is an OpenCode session: its conversation stays with its folder. \
             Put the folder back (Recreate) or archive it.",
            s.name
        );
    }
    let r = match known {
        Some(r) => r,
        None => {
            let Some(t) = target(s, stored, projects, open) else {
                bail!(
                    "{}'s folder {} is there: nothing to recover",
                    s.name,
                    s.project_path
                );
            };
            recovery(s, t, h)
        }
    };
    let offered = r.options.iter().find(|o| o.how == how).cloned();
    let opt = match (how, offered) {
        (How::Path, _) => Opt {
            how,
            note: String::new(),
            to: Some(given_path(params)?),
            start: None,
            branch: None,
            auto: false,
        },
        (_, Some(o)) => o,
        (_, None) => {
            let names: Vec<&str> = r
                .options
                .iter()
                .map(|o| o.how.name())
                .filter(|n| *n != "archive")
                .collect();
            bail!(
                "{how_s} doesn't apply to {} now; what does: {}",
                s.name,
                if names.is_empty() {
                    "archive it".to_string()
                } else {
                    names.join(", ")
                }
            );
        }
    };
    let mut out = Plan {
        id: s.id.clone(),
        name: s.name.clone(),
        from: s.project_path.clone(),
        place: Place {
            project_path: String::new(),
            repo_path: None,
            workspace_path: None,
            branch: None,
        },
        head: None,
        how,
        by,
        made: Made::Nothing,
        status: s.status,
        conversation: "here",
        copied: None,
        auto,
    };
    let dest = match how {
        How::Recreate | How::RecreateNew => {
            let repo = r.repo.clone().context("no repo to recreate it in")?;
            let branch = opt
                .branch
                .clone()
                .or_else(|| r.target.branch.clone())
                .context("its branch isn't known")?;
            let branch = match params["branch"].as_str().map(str::trim) {
                Some(b) if !b.is_empty() && b != branch && how == How::Recreate => {
                    let dir = Path::new(&r.target.folder);
                    if !git::branch_exists(&repo, b) {
                        bail!("{repo} has no branch {b}");
                    }
                    if let Some((at, _)) = git::checked_out_elsewhere(&repo, b, dir) {
                        bail!("{b} is checked out at {at}: it can't be put back here too");
                    }
                    b.to_string()
                }
                _ => branch,
            };
            let dir = PathBuf::from(&r.target.folder);
            git::clear_missing_worktree(&repo, &dir)?;
            git::worktree_add(&repo, &branch, &dir, opt.start.as_deref())
                .with_context(|| format!("putting the worktree back at {}", dir.display()))?;
            out.made = match how {
                How::Recreate => Made::Worktree { repo, dir },
                _ => Made::WorktreeAndBranch { repo, branch, dir },
            };
            out.head = opt.start.clone();
            r.target.folder.clone()
        }
        _ => opt.to.clone().context("no folder to go to")?,
    };
    out.place = place_of(&dest);
    if how.elsewhere() {
        relocate(s, stored, projects, &dest, &mut out)?;
    }
    Ok(out)
}

/// Whether session `s` has an agent running in a pane: a status other
/// than stopped or error, and its tmux session there with its pane alive.
/// A session in `error` (its start failed) or whose pane is gone has
/// none, and can be recovered. Asks tmux: never under the DB lock.
fn has_live_pane(s: &Session) -> bool {
    use rlord_core::tmux;
    !matches!(s.status, Status::Stopped | Status::Error)
        && s.tmux_session
            .as_deref()
            .is_some_and(|t| tmux::has_session(t) && tmux::format(t, "#{pane_dead}") != "1")
}

/// The `path` param of a `how: "path"`: an absolute folder that is there.
fn given_path(params: &Value) -> Result<String> {
    let p = params["path"]
        .as_str()
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .context("how: path needs path (an absolute folder)")?;
    if !Path::new(p).is_absolute() {
        bail!("{p}: give an absolute path");
    }
    if !Path::new(p).is_dir() {
        bail!("{p} is not a folder");
    }
    Ok(resolved(p))
}

/// Make the conversation of session `s` resumable in `dest`: a Claude
/// transcript (and its side files) copied under `dest`'s project folder;
/// nothing for Codex (resumed by id: `Agent::resume` answers its
/// working-directory question).
fn relocate(
    s: &Session,
    stored: Option<&str>,
    projects: &Path,
    dest: &str,
    out: &mut Plan,
) -> Result<()> {
    if Agent::parse(&s.agent) != Some(Agent::Claude) {
        return Ok(());
    }
    let id = s
        .agent_session
        .as_deref()
        .filter(|_| s.agent_session_trust != "scavenged");
    let Some((src, _)) = id.and_then(|id| moves::find_conversation(projects, id, stored)) else {
        // (Its next start is a new conversation under the same id.)
        out.conversation = "none";
        return Ok(());
    };
    // (Filed under that folder already: nothing to copy.)
    if src.parent()
        == Some(
            projects
                .join(claude::project_slug(&resolved(dest)))
                .as_path(),
        )
    {
        return Ok(());
    }
    let r =
        claude::relocate(projects, &src, dest).map_err(|e| anyhow::anyhow!("{}: {e}", s.name))?;
    out.conversation = "copied";
    out.copied = Some((src, r.path, r.copied));
    Ok(())
}

/// Record a `plan` under the DB lock, if session `plan.id` is still where
/// and as it was (stopped, in the same folder). Else an error: the caller
/// calls `undo` once the DB lock is released.
pub fn commit(db: &Db, plan: &Plan) -> Result<Value> {
    let s = db.resolve_ref(&plan.id)?;
    if s.project_path != plan.from || s.status != plan.status {
        bail!("{} changed meanwhile: try again", plan.name);
    }
    let why = match plan.how {
        How::Conversation => "moved",
        h if h.elsewhere() => "relocated",
        _ => "recreated",
    };
    let seed = db.atomically(|| {
        moves::apply_with(
            db,
            &s.id,
            &plan.from,
            &plan.place,
            plan.head.as_deref(),
            why,
            &plan.by,
            plan.auto,
        )?;
        // Put somewhere else, or on another branch: its agent is told
        // where it is now (one note, replaced; `context::place_note`).
        // Back in its own folder on its branch: none (the repoint above
        // removed any earlier one).
        let elsewhere = resolved(&plan.place.project_path) != resolved(&plan.from);
        if elsewhere || plan.place.branch != s.branch {
            let new_top = plan
                .place
                .workspace_path
                .clone()
                .or(plan.place.repo_path.clone())
                .unwrap_or(plan.place.project_path.clone());
            let earlier: Vec<(String, String)> = db
                .places_of(&s.id)?
                .into_iter()
                .filter(|p| p.path != new_top && p.path != plan.from)
                .map(|p| (p.path, p.branch))
                .collect();
            let body = crate::context::place_note(
                &plan.place.project_path,
                plan.place.branch.as_deref(),
                &plan.from,
                plan.auto,
                &earlier,
            );
            crate::context::set_place_note(db, &s.id, &body, rlord_core::types::now_ms())?;
        }
        match &plan.copied {
            Some((from, to, fresh)) => carry_transcript(db, &s.id, from, to, *fresh),
            None => Ok(None),
        }
    })?;
    // (In memory once the DB has it.)
    if let Some(seed) = seed {
        rlord_core::agents::transcript::seed_cursors(vec![seed]);
    }
    Ok(json!({
        "moved": s.id,
        "name": s.name,
        "from": plan.from,
        "to": plan.place.project_path,
        "branch": plan.place.branch,
        "how": plan.how.name(),
        "conversation": plan.conversation,
    }))
}

/// Session `id`'s transcript is now `to`: its source; and, when `to` was
/// copied from `from` just now (`fresh`), `from`'s read position carried
/// over (the same bytes), so stats and search don't count the
/// conversation twice. A copy kept as it was keeps its own position.
/// Returns the position to load into memory once committed.
fn carry_transcript(
    db: &Db,
    id: &str,
    from: &Path,
    to: &Path,
    fresh: bool,
) -> Result<Option<(PathBuf, rlord_core::agents::transcript::CursorState)>> {
    use std::os::unix::fs::MetadataExt;
    db.upsert_transcript_source(id, &to.to_string_lossy())?;
    if !fresh {
        return Ok(None);
    }
    let from_s = from.to_string_lossy();
    let Some((_, mut st)) = db.transcript_cursors_for(&[&from_s])?.into_iter().next() else {
        return Ok(None);
    };
    let Ok(meta) = std::fs::metadata(to) else {
        return Ok(None);
    };
    st.ino = meta.ino();
    st.offset = st.offset.min(meta.len());
    db.save_transcript_cursors(&[(to.to_path_buf(), st.clone())])?;
    Ok(Some((to.to_path_buf(), st)))
}

/// Undo what a `plan` made when its `commit` failed: the worktree it put
/// back (and the branch, when it made that too). Copied transcripts stay
/// (harmless: Claude leaves such copies itself). Outside the DB lock.
pub fn undo(plan: &Plan) {
    let r = match &plan.made {
        Made::Nothing => Ok(()),
        Made::Worktree { repo, dir } => git::worktree_remove(repo, dir),
        Made::WorktreeAndBranch { repo, branch, dir } => git::worktree_discard(repo, branch, dir),
    };
    if let Err(e) = r {
        tracing::warn!(session = %plan.id, error = %e, "undoing a recovery");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rlord_core::db::NewSession;

    /// A temp repo with one commit on `main`, a worktree `feat/x` at
    /// `<repo>/.worktrees/x`, and Claude's projects dir.
    struct Repo {
        _tmp: tempfile::TempDir,
        root: PathBuf,
        repo: String,
        wt: String,
        projects: PathBuf,
    }

    fn git_in(dir: &str, args: &[&str]) -> String {
        let o = std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(args)
            .output()
            .unwrap();
        assert!(
            o.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&o.stderr)
        );
        String::from_utf8_lossy(&o.stdout).trim().to_string()
    }

    fn repo() -> Repo {
        let tmp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(tmp.path()).unwrap();
        let repo = root.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let r = repo.to_string_lossy().into_owned();
        git_in(&r, &["init", "-q", "-b", "main"]);
        git_in(&r, &["commit", "-q", "--allow-empty", "-m", "one"]);
        let wt = repo.join(".worktrees/x").to_string_lossy().into_owned();
        git_in(&r, &["worktree", "add", "-q", "-b", "feat/x", &wt]);
        Repo {
            projects: root.join("projects"),
            root,
            repo: r,
            wt,
            _tmp: tmp,
        }
    }

    fn mk(db: &Db, id: &str, agent: &str, r: &Repo) -> Session {
        db.insert_session(&NewSession {
            id,
            name: id,
            agent,
            agent_session: Some("c-1"),
            project_path: &r.wt,
            tmux_session: None,
            launch_spec: "{}",
            created_at: 1,
            repo_path: Some(&r.repo),
            workspace_path: Some(&r.wt),
            branch: Some("feat/x"),
            role: "",
        })
        .unwrap();
        db.set_status(id, Status::Stopped, 2).unwrap();
        db.resolve_ref(id).unwrap()
    }

    fn hows(r: &Recovery) -> Vec<&'static str> {
        r.options.iter().map(|o| o.how.name()).collect()
    }

    fn rec(s: &Session, r: &Repo) -> Recovery {
        recovery(
            s,
            target(s, None, &r.projects, None).expect("a target"),
            &History::default(),
        )
    }

    fn plan_commit_h(db: &Db, s: &Session, r: &Repo, params: Value, h: &History) -> Result<Value> {
        let open = db.folders_of(&s.id)?.into_iter().next();
        let p = plan(s, None, open.as_ref(), &params, &r.projects, h)?;
        commit(db, &p)
    }

    fn plan_commit(db: &Db, s: &Session, r: &Repo, params: Value) -> Result<Value> {
        let open = db.folders_of(&s.id)?.into_iter().next();
        let p = plan(
            s,
            None,
            open.as_ref(),
            &params,
            &r.projects,
            &History::default(),
        )?;
        commit(db, &p)
    }

    /// A transcript of `id` filed under folder `cwd`.
    fn transcript(projects: &Path, cwd: &str, id: &str) -> PathBuf {
        let dir = projects.join(claude::project_slug(cwd));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join(format!("{id}.jsonl"));
        let line = json!({"type": "user", "cwd": cwd, "message": {"content": "hi"}});
        std::fs::write(&p, format!("{line}\n")).unwrap();
        p
    }

    /// The row's folder is gone but its Claude conversation is filed under
    /// another folder that is there (rlord missed a move): following it is
    /// the default, as a restart would, and it moves the record only.
    #[test]
    fn a_conversation_in_a_folder_that_is_there_is_followed() {
        let r = repo();
        let db = Db::open_in_memory().unwrap();
        let s = mk(&db, "s", "claude", &r);
        git_in(&r.repo, &["worktree", "remove", &r.wt]);
        transcript(&r.projects, &r.repo, "c-1");
        let t = target(&s, None, &r.projects, None).unwrap();
        assert_eq!(t.conversation_at.as_deref(), Some(r.repo.as_str()));
        let got = recovery(&s, t, &History::default());
        assert_eq!(hows(&got)[0], "conversation");
        let v = plan_commit(&db, &s, &r, json!({"ref": "s", "how": "conversation"})).unwrap();
        assert_eq!(
            (v["to"].as_str(), v["conversation"].as_str()),
            (Some(r.repo.as_str()), Some("here"))
        );
        assert_eq!(db.folders_of("s").unwrap()[1].why.as_deref(), Some("moved"));
        // Nothing copied: its transcript was there already.
        let copies = claude::transcripts_of_id_in(&r.projects, "c-1");
        assert_eq!(copies.len(), 1);
    }

    /// `move {path}` without `how`: the plain repoint when its conversation
    /// is filed under the path already (or there is none), a recovery
    /// (`how: "path"`) when it has to follow; never for a folder that is
    /// there with nothing to recover.
    #[test]
    fn a_path_is_a_recovery_only_when_the_conversation_must_follow() {
        let r = repo();
        let db = Db::open_in_memory().unwrap();
        let s = mk(&db, "s", "claude", &r);
        let other = r.root.join("other");
        std::fs::create_dir_all(&other).unwrap();
        let other = other.to_string_lossy().into_owned();
        // Folder there: never.
        assert!(!path_is_recovery(&s, None, &r.projects, None, &other));
        git_in(&r.repo, &["worktree", "remove", &r.wt]);
        // No conversation on disk: the plain repoint handles it.
        assert!(!path_is_recovery(&s, None, &r.projects, None, &other));
        // Filed under the path already: plain.
        transcript(&r.projects, &other, "c-1");
        assert!(!path_is_recovery(&s, None, &r.projects, None, &other));
        // Filed elsewhere (its old folder): it must follow: a recovery.
        let p2 = r.projects.join("x");
        transcript(&p2, &r.wt, "c-1");
        assert!(path_is_recovery(&s, None, &p2, None, &other));
        // Codex: nothing to find on disk; a gone folder makes it a recovery.
        let cx = mk(&db, "cx", "codex", &r);
        assert!(path_is_recovery(&cx, None, &r.projects, None, &other));
    }

    /// A copy already at the destination that is further along is kept,
    /// and so is its own read position: the source's doesn't overwrite it.
    #[test]
    fn a_kept_copy_keeps_its_own_read_position() {
        use rlord_core::agents::transcript::CursorState;
        let r = repo();
        let db = Db::open_in_memory().unwrap();
        let s = mk(&db, "s", "claude", &r);
        let src = transcript(&r.projects, &r.wt, "c-1");
        let dest_dir = r.projects.join(claude::project_slug(&r.repo));
        std::fs::create_dir_all(&dest_dir).unwrap();
        let dest = dest_dir.join("c-1.jsonl");
        // Further along there (larger, newer).
        let src_text = std::fs::read_to_string(&src).unwrap();
        std::fs::write(&dest, format!("{src_text}{src_text}")).unwrap();
        let mine = CursorState {
            offset: 99,
            turns: 9,
            ..Default::default()
        };
        let theirs = CursorState {
            offset: 5,
            turns: 1,
            ..Default::default()
        };
        db.save_transcript_cursors(&[(dest.clone(), mine), (src.clone(), theirs)])
            .unwrap();
        git_in(&r.repo, &["worktree", "remove", &r.wt]);
        let stored = src.to_string_lossy().into_owned();
        // (Its conversation is under the main checkout now: the
        // `conversation` option; `main` goes the same way.)
        let p = plan(
            &s,
            Some(&stored),
            None,
            &json!({"how": "main"}),
            &r.projects,
            &History::default(),
        )
        .unwrap();
        commit(&db, &p).unwrap();
        let dest_s = dest.to_string_lossy().into_owned();
        let c = db.transcript_cursors_for(&[&dest_s]).unwrap();
        assert_eq!((c[0].1.offset, c[0].1.turns), (99, 9));
    }

    /// A session in `error` (its start failed: no pane) or "running" with
    /// no pane left is recovered: the test is the pane, not the status.
    #[test]
    fn a_session_with_no_live_pane_is_recovered() {
        let r = repo();
        let db = Db::open_in_memory().unwrap();
        mk(&db, "s", "claude", &r);
        db.set_status("s", Status::Error, 3).unwrap();
        git_in(&r.repo, &["worktree", "remove", &r.wt]);
        let s = db.resolve_ref("s").unwrap();
        assert_eq!(s.status, Status::Error);
        plan_commit(&db, &s, &r, json!({"ref": "s", "how": "recreate"})).unwrap();
        assert!(Path::new(&r.wt).is_dir());
        // Idle on record, its tmux session gone: recovered too.
        mk(&db, "t", "codex", &r);
        db.set_status("t", Status::Idle, 4).unwrap();
        let mut s2 = db.resolve_ref("t").unwrap();
        s2.project_path = "/nonexistent/rlord-gone".into();
        s2.tmux_session = Some("rlord-no-such-session".into());
        assert!(!has_live_pane(&s2));
    }

    /// A locked worktree (a drive not mounted?) is never put back or
    /// forced: not offered, and refused if asked, saying how to unlock it.
    #[test]
    fn a_locked_worktree_is_not_put_back() {
        let r = repo();
        let db = Db::open_in_memory().unwrap();
        let s = mk(&db, "s", "claude", &r);
        git_in(&r.repo, &["worktree", "lock", &r.wt]);
        std::fs::remove_dir_all(&r.wt).unwrap();
        let got = rec(&s, &r);
        assert!(got.locked);
        assert!(!hows(&got).contains(&"recreate"), "{:?}", hows(&got));
        assert!(got.to_json()["hint"]
            .as_str()
            .unwrap()
            .contains("git worktree unlock"));
        let e = git::clear_missing_worktree(&r.repo, Path::new(&r.wt))
            .unwrap_err()
            .to_string();
        assert!(e.contains("is locked"), "{e}");
        assert!(git_in(&r.repo, &["worktree", "list", "--porcelain"]).contains("locked"));
    }

    #[test]
    fn a_folder_that_is_there_has_nothing_to_recover() {
        let r = repo();
        let db = Db::open_in_memory().unwrap();
        let s = mk(&db, "s", "claude", &r);
        assert_eq!(target(&s, None, &r.projects, None), None);
    }

    /// A removed worktree whose branch is there and checked out nowhere:
    /// recreate first, then main, path and archive.
    #[test]
    fn a_removed_worktree_is_recreated_at_the_same_path() {
        let r = repo();
        let db = Db::open_in_memory().unwrap();
        let s = mk(&db, "s", "claude", &r);
        git_in(&r.repo, &["worktree", "remove", &r.wt]);
        let got = rec(&s, &r);
        assert_eq!(hows(&got), ["recreate", "main", "path", "archive"]);
        // Its own branch at its own path: a restart may do it unasked.
        assert_eq!(got.auto().map(|o| o.how), Some(How::Recreate));
        let v = plan_commit(&db, &s, &r, json!({"ref": "s", "how": "recreate"})).unwrap();
        assert_eq!(v["how"], "recreate");
        assert_eq!(v["conversation"], "here");
        assert!(Path::new(&r.wt).is_dir());
        assert_eq!(git::checked_out_branch(&r.wt).as_deref(), Some("feat/x"));
        let f = db.folders_of("s").unwrap();
        assert_eq!(f[1].why.as_deref(), Some("recreated"));
        assert_eq!(f[0].path, r.wt);
        // Back where it was, on its branch: no note.
        assert!(db.context_rows("s").unwrap().is_empty());
        // Removed with `rm` (git still lists it): cleared, then recreated.
        let s = db.resolve_ref("s").unwrap();
        std::fs::remove_dir_all(&r.wt).unwrap();
        assert_eq!(hows(&rec(&s, &r))[0], "recreate");
        plan_commit(&db, &s, &r, json!({"ref": "s", "how": "recreate"})).unwrap();
        assert!(Path::new(&r.wt).is_dir());
    }

    /// The branch is checked out in the main checkout: `checkout` (not
    /// `recreate`), for agents that can go elsewhere; OpenCode can't.
    #[test]
    fn a_branch_checked_out_elsewhere_offers_that_folder() {
        let r = repo();
        let db = Db::open_in_memory().unwrap();
        let s = mk(&db, "s", "codex", &r);
        git_in(&r.repo, &["worktree", "remove", &r.wt]);
        git_in(&r.repo, &["checkout", "-q", "feat/x"]);
        let got = rec(&s, &r);
        assert_eq!(hows(&got), ["checkout", "path", "archive"]);
        assert_eq!(got.options[0].to.as_deref(), Some(r.repo.as_str()));
        assert!(got.options[0].auto, "nobody else's folder");
        // Another live session lives there: offered, never taken unasked.
        let h = History {
            homes: vec![r.repo.clone()],
            ..History::default()
        };
        let t = target(&s, None, &r.projects, None).unwrap();
        let busy = recovery(&s, t, &h);
        assert_eq!(hows(&busy), ["checkout", "path", "archive"]);
        assert!(busy.auto().is_none());
        let v = plan_commit(&db, &s, &r, json!({"ref": "s", "how": "checkout"})).unwrap();
        assert_eq!(v["to"], r.repo);
        assert_eq!(
            db.folders_of("s").unwrap()[1].why.as_deref(),
            Some("relocated")
        );
        let oc = mk(&db, "oc", "opencode", &r);
        assert_eq!(hows(&rec(&oc, &r)), ["archive"]);
        let e = plan_commit(&db, &oc, &r, json!({"ref": "oc", "how": "main"}))
            .unwrap_err()
            .to_string();
        assert!(e.contains("OpenCode session"), "{e}");
    }

    /// The branch is gone too: a new one of the same name at the same
    /// path, from the commit last seen there when it still exists, else
    /// from the base; merged into the base is said.
    #[test]
    fn a_deleted_branch_starts_again_from_its_last_commit_or_the_base() {
        let r = repo();
        let db = Db::open_in_memory().unwrap();
        let s = mk(&db, "s", "claude", &r);
        git_in(&r.wt, &["commit", "-q", "--allow-empty", "-m", "work"]);
        let head = git_in(&r.wt, &["rev-parse", "HEAD"]);
        db.note_folder_head("s", &r.wt, Some("feat/x"), Some(&head))
            .unwrap();
        git_in(&r.repo, &["worktree", "remove", &r.wt]);
        git_in(&r.repo, &["branch", "-D", "feat/x"]);
        let open = db.folders_of("s").unwrap().into_iter().next();
        let got = recovery(
            &s,
            target(&s, None, &r.projects, open.as_ref()).unwrap(),
            &History::default(),
        );
        assert_eq!(hows(&got)[0], "recreate_new");
        assert!(
            got.options[0].note.contains("its last commit"),
            "{:?}",
            got.options[0]
        );
        assert!(!got.merged);
        plan_commit(&db, &s, &r, json!({"ref": "s", "how": "recreate_new"})).unwrap();
        assert_eq!(git_in(&r.wt, &["rev-parse", "HEAD"]), head);
        assert_eq!(git::checked_out_branch(&r.wt).as_deref(), Some("feat/x"));
        // Its commit gone too (never seen): from main, and merged (main has
        // it all).
        let s = db.resolve_ref("s").unwrap();
        git_in(&r.repo, &["worktree", "remove", "--force", &r.wt]);
        git_in(&r.repo, &["branch", "-D", "feat/x"]);
        db.note_folder_head(
            "s",
            &r.wt,
            None,
            Some("0000000000000000000000000000000000000000"),
        )
        .unwrap();
        let open = db.folders_of("s").unwrap().into_iter().next();
        let got = recovery(
            &s,
            target(&s, None, &r.projects, open.as_ref()).unwrap(),
            &History::default(),
        );
        assert!(
            got.options[0].note.contains("from main"),
            "{:?}",
            got.options[0]
        );
        // Merged: its last commit (gone) can't say; the branch gone and no
        // commit: not claimed.
        assert!(!got.merged);
        assert!(got.to_json()["hint"].is_null());
    }

    #[test]
    fn a_merged_branch_hints_archive_but_never_defaults_to_it() {
        let r = repo();
        let db = Db::open_in_memory().unwrap();
        let s = mk(&db, "s", "claude", &r);
        // Only created, no commit of its own: never "merged".
        git_in(&r.repo, &["worktree", "remove", &r.wt]);
        assert!(!rec(&s, &r).merged);
        // A commit on it, merged into main: merged.
        git_in(&r.repo, &["worktree", "add", "-q", &r.wt, "feat/x"]);
        git_in(&r.wt, &["commit", "-q", "--allow-empty", "-m", "work"]);
        git_in(&r.repo, &["merge", "-q", "--ff-only", "feat/x"]);
        git_in(&r.repo, &["worktree", "remove", &r.wt]);
        let got = rec(&s, &r);
        assert!(got.merged);
        let v = got.to_json();
        assert_eq!(v["default"], "recreate");
        assert!(
            v["hint"].as_str().unwrap().contains("merged into main"),
            "{v}"
        );
    }

    #[test]
    fn not_a_repo_offers_another_folder_or_archive() {
        let r = repo();
        let db = Db::open_in_memory().unwrap();
        let gone = r.root.join("plain/gone").to_string_lossy().into_owned();
        db.insert_session(&NewSession {
            id: "p",
            name: "p",
            agent: "claude",
            agent_session: None,
            project_path: &gone,
            tmux_session: None,
            launch_spec: "{}",
            created_at: 1,
            repo_path: None,
            workspace_path: None,
            branch: None,
            role: "",
        })
        .unwrap();
        let s = db.resolve_ref("p").unwrap();
        assert_eq!(hows(&rec(&s, &r)), ["path", "archive"]);
    }

    /// A recovery that no longer applies is refused, naming what does; a
    /// running session is refused; a row that changed between plan and
    /// commit undoes the worktree the plan made (its branch kept).
    #[test]
    fn a_stale_or_running_recovery_is_refused_and_undone() {
        let r = repo();
        let db = Db::open_in_memory().unwrap();
        let s = mk(&db, "s", "claude", &r);
        git_in(&r.repo, &["worktree", "remove", &r.wt]);
        let e = plan_commit(&db, &s, &r, json!({"ref": "s", "how": "recreate_new"}))
            .unwrap_err()
            .to_string();
        assert!(e.contains("what does: recreate"), "{e}");
        // An agent alive in its pane (a scratch tmux server): refused.
        let mut running = s.clone();
        running.status = Status::Idle;
        let pane = format!("rlord-recover-{}", std::process::id());
        rlord_core::tmux::new_session(&pane, &r.repo, "sleep 30").unwrap();
        running.tmux_session = Some(pane.clone());
        let e = plan(
            &running,
            None,
            None,
            &json!({"how": "recreate"}),
            &r.projects,
            &History::default(),
        )
        .unwrap_err()
        .to_string();
        let _ = rlord_core::tmux::kill_session(&pane);
        assert!(e.contains("stop it first"), "{e}");
        let p = plan(
            &s,
            None,
            None,
            &json!({"how": "recreate"}),
            &r.projects,
            &History::default(),
        )
        .unwrap();
        assert!(Path::new(&r.wt).is_dir());
        db.set_status("s", Status::Idle, 9).unwrap();
        assert!(commit(&db, &p)
            .unwrap_err()
            .to_string()
            .contains("changed meanwhile"));
        undo(&p);
        assert!(!Path::new(&r.wt).exists());
        assert!(git::branch_exists(&r.repo, "feat/x"));
        assert_eq!(db.resolve_ref("s").unwrap().project_path, r.wt);
    }

    fn place(path: &str, branch: &str, repo: Option<&str>, at: i64, source: &str) -> PlaceRow {
        PlaceRow {
            path: path.into(),
            branch: branch.into(),
            repo_path: repo.map(str::to_string),
            head: None,
            first_seen: at,
            last_seen: at,
            count: 1,
            source: source.into(),
            why: None,
        }
    }

    /// `worked`: the newest place that is there, in the session's own
    /// repo, not the main checkout; gone ones, other repos and folders a
    /// tool noted outside the repo are skipped. It comes first (before
    /// putting the worktree back); OpenCode can't go there.
    #[test]
    fn the_last_place_it_worked_in_comes_first() {
        let r = repo();
        let db = Db::open_in_memory().unwrap();
        let s = mk(&db, "s", "codex", &r);
        let y = format!("{}/.worktrees/y", r.repo);
        git_in(&r.repo, &["worktree", "add", "-q", "-b", "feat/y", &y]);
        let other = r.root.join("other");
        std::fs::create_dir_all(&other).unwrap();
        let other = other.to_string_lossy().into_owned();
        let h = History {
            places: vec![
                place(&r.repo, "main", Some(&r.repo), 60, "hook"),
                place(&other, "", None, 50, "tool"),
                place("/nonexistent/rlord/z", "z", Some(&r.repo), 40, "hook"),
                place(&other, "o", Some("/elsewhere"), 30, "hook"),
                place(&y, "feat/y", Some(&r.repo), 20, "hook"),
                place(&r.wt, "feat/x", Some(&r.repo), 10, "hook"),
            ],
            folders: Vec::new(),
            homes: Vec::new(),
        };
        git_in(&r.repo, &["worktree", "remove", &r.wt]);
        let t = target(&s, None, &r.projects, None).unwrap();
        let got = recovery(&s, t.clone(), &h);
        assert_eq!(
            hows(&got),
            ["worked", "recreate", "main", "path", "archive"]
        );
        assert_eq!(got.options[0].to.as_deref(), Some(y.as_str()));
        assert_eq!(got.options[0].branch.as_deref(), Some("feat/y"));
        // Seen there once only: offered, not taken unasked; a restart
        // takes its own branch put back instead.
        assert!(!got.options[0].auto);
        assert_eq!(got.auto().map(|o| o.how), Some(How::Recreate));
        // Seen there twice (or said so itself, or on its own branch):
        // taken unasked.
        let mut h2 = h.clone();
        h2.places[4].count = 2;
        let t2 = target(&s, None, &r.projects, None).unwrap();
        assert_eq!(
            recovery(&s, t2, &h2).auto().map(|o| o.how),
            Some(How::Worked)
        );
        // Another branch checked out there now: not taken unasked (its
        // own branch put back instead).
        git_in(&y, &["checkout", "-q", "-b", "other"]);
        let t2 = target(&s, None, &r.projects, None).unwrap();
        let got2 = recovery(&s, t2, &h2);
        assert_eq!(hows(&got2)[0], "worked");
        assert!(!got2.options[0].auto);
        assert_eq!(got2.auto().map(|o| o.how), Some(How::Recreate));
        git_in(&y, &["checkout", "-q", "feat/y"]);
        // Another live session's home (or a folder holding it): never
        // offered as where it worked.
        h2.homes = vec![format!("{y}/sub")];
        let t2 = target(&s, None, &r.projects, None).unwrap();
        assert_eq!(
            hows(&recovery(&s, t2, &h2)),
            ["recreate", "main", "path", "archive"]
        );
        // An empty history: as before.
        assert_eq!(
            hows(&recovery(&s, t, &History::default())),
            ["recreate", "main", "path", "archive"]
        );
        // OpenCode stays with its folder.
        let oc = mk(&db, "oc", "opencode", &r);
        let t = target(&oc, None, &r.projects, None).unwrap();
        assert_eq!(hows(&recovery(&oc, t, &h)), ["recreate", "archive"]);
        // Carried out: it continues there.
        let p = plan(&s, None, None, &json!({"how": "worked"}), &r.projects, &h).unwrap();
        let v = commit(&db, &p).unwrap();
        assert_eq!(
            (v["to"].as_str(), v["how"].as_str()),
            (Some(y.as_str()), Some("worked"))
        );
        assert_eq!(
            db.folders_of("s").unwrap()[1].why.as_deref(),
            Some("relocated")
        );
        // (Its new home is a place too.)
        assert_eq!(db.places_of("s").unwrap()[0].path, y);
        // Its agent is told where it is now, and where it was.
        let notes = db.context_rows("s").unwrap();
        let note = &notes.iter().find(|r| r.source == "rlord").unwrap().body;
        assert!(
            note.contains(&format!(
                "rlord put this session in `{y}` on branch `feat/y`"
            )),
            "{note}"
        );
        assert!(
            note.contains(&format!("its folder `{}` was gone", r.wt)),
            "{note}"
        );
        // Moved home by hand: the note no longer holds, and goes.
        moves::apply(&db, "s", &y, &place_of(&r.repo), "user").unwrap();
        assert!(db.context_rows("s").unwrap().is_empty());
    }

    /// Where it last worked is where its own branch is checked out now:
    /// offered once, as `worked`, and taken unasked as `checkout` would be.
    #[test]
    fn a_merged_option_keeps_either_auto() {
        let r = repo();
        let db = Db::open_in_memory().unwrap();
        let s = mk(&db, "s", "codex", &r);
        let y = format!("{}/.worktrees/y", r.repo);
        git_in(&r.repo, &["worktree", "add", "-q", "-b", "feat/y", &y]);
        git_in(&r.repo, &["worktree", "remove", &r.wt]);
        git_in(&y, &["checkout", "-q", "feat/x"]);
        // Seen there once, on another branch: not a clear sign by itself.
        let h = History::new(
            vec![place(&y, "feat/y", Some(&r.repo), 20, "hook")],
            Vec::new(),
            Vec::new(),
        );
        let t = target(&s, None, &r.projects, None).unwrap();
        let got = recovery(&s, t, &h);
        assert_eq!(hows(&got)[0], "worked");
        assert!(!hows(&got).contains(&"checkout"), "{:?}", hows(&got));
        assert!(got.options[0].auto, "checkout's auto kept");
        assert_eq!(got.auto().map(|o| o.how), Some(How::Worked));
    }

    /// Its conversation is in the place it last worked in: offered once,
    /// as following its conversation.
    #[test]
    fn a_place_that_is_its_conversations_folder_is_offered_once() {
        let r = repo();
        let db = Db::open_in_memory().unwrap();
        let s = mk(&db, "s", "claude", &r);
        let y = format!("{}/.worktrees/y", r.repo);
        git_in(&r.repo, &["worktree", "add", "-q", "-b", "feat/y", &y]);
        transcript(&r.projects, &y, "c-1");
        git_in(&r.repo, &["worktree", "remove", &r.wt]);
        let mut p = place(&y, "feat/y", Some(&r.repo), 20, "tool");
        p.count = 2;
        let h = History::new(vec![p], Vec::new(), Vec::new());
        let t = target(&s, None, &r.projects, None).unwrap();
        assert_eq!(t.conversation_at.as_deref(), Some(y.as_str()));
        let got = recovery(&s, t, &h);
        assert_eq!(
            hows(&got),
            ["conversation", "recreate", "main", "path", "archive"]
        );
    }

    /// Its own branch is gone: the worktree is put back on the newest
    /// branch its history names that is there and checked out nowhere; a
    /// `branch` asked for is checked again.
    #[test]
    fn recreate_takes_the_newest_branch_that_can_be_put_back() {
        let r = repo();
        let db = Db::open_in_memory().unwrap();
        let s = mk(&db, "s", "claude", &r);
        git_in(&r.repo, &["branch", "feat/old"]);
        git_in(&r.repo, &["branch", "feat/older"]);
        git_in(&r.repo, &["worktree", "remove", &r.wt]);
        git_in(&r.repo, &["branch", "-D", "feat/x"]);
        let h = History {
            places: vec![
                // (main is checked out: skipped; feat/gone isn't there.)
                place(&r.wt, "main", Some(&r.repo), 40, "hook"),
                place(&r.wt, "feat/gone", Some(&r.repo), 30, "hook"),
                place(&r.wt, "feat/old", Some(&r.repo), 20, "hook"),
            ],
            folders: Vec::new(),
            homes: Vec::new(),
        };
        let t = target(&s, None, &r.projects, None).unwrap();
        let got = recovery(&s, t, &h);
        assert_eq!(hows(&got)[..2], ["recreate", "recreate_new"]);
        assert_eq!(got.options[0].branch.as_deref(), Some("feat/old"));
        // Not its own branch: never taken unasked, nor a new branch.
        assert!(got.auto().is_none(), "the dialog's");
        assert!(
            got.options[0].note.contains("feat/old"),
            "{:?}",
            got.options[0]
        );
        assert_eq!(got.to_json()["options"][0]["branch"], "feat/old");
        // Asked for a branch checked out elsewhere: refused.
        let e = plan(
            &s,
            None,
            None,
            &json!({"how": "recreate", "branch": "main"}),
            &r.projects,
            &h,
        )
        .unwrap_err()
        .to_string();
        assert!(e.contains("checked out at"), "{e}");
        // Another that can: taken.
        let p = plan(
            &s,
            None,
            None,
            &json!({"how": "recreate", "branch": "feat/older"}),
            &r.projects,
            &h,
        )
        .unwrap();
        assert_eq!(
            git::checked_out_branch(&r.wt).as_deref(),
            Some("feat/older")
        );
        undo(&p);
        // The offered one.
        let v = plan_commit_h(&db, &s, &r, json!({"ref": "s", "how": "recreate"}), &h).unwrap();
        assert_eq!(v["branch"], "feat/old");
        // Same folder, another branch: its agent is told.
        let notes = db.context_rows("s").unwrap();
        assert!(
            notes[0].body.contains("on branch `feat/old`"),
            "{}",
            notes[0].body
        );
        assert_eq!(git::checked_out_branch(&r.wt).as_deref(), Some("feat/old"));
        // Closed folder rows count too (after the places).
        let h2 = History {
            places: Vec::new(),
            folders: vec![FolderRow {
                path: "/nonexistent/rlord/q".into(),
                repo_path: Some(r.repo.clone()),
                workspace_path: None,
                branch: Some("feat/older".into()),
                head: None,
                first_head: None,
                from: None,
                to: Some(5),
                why: None,
                by: None,
            }],
            homes: Vec::new(),
        };
        assert_eq!(
            history_branch(&r.repo, Path::new("/nonexistent/rlord/q2"), None, &h2).as_deref(),
            Some("feat/older")
        );
    }

    /// Claude to another folder: its transcript and side files are copied
    /// under the new folder's project directory (the original untouched),
    /// its source repointed, and a restart then resumes it as is.
    #[test]
    fn a_claude_session_moved_elsewhere_takes_a_copy_of_its_conversation() {
        let r = repo();
        let db = Db::open_in_memory().unwrap();
        let s = mk(&db, "s", "claude", &r);
        let old_dir = r.projects.join(claude::project_slug(&r.wt));
        std::fs::create_dir_all(old_dir.join("c-1/subagents")).unwrap();
        let src = old_dir.join("c-1.jsonl");
        let line = json!({"type": "user", "cwd": r.wt, "message": {"content": "hi"}});
        std::fs::write(&src, format!("{line}\n")).unwrap();
        std::fs::write(old_dir.join("c-1/subagents/agent-a.jsonl"), "{}\n").unwrap();
        db.upsert_transcript_source("s", &src.to_string_lossy())
            .unwrap();
        // A read position for it (stats read it): carried to the copy,
        // inside the commit's transaction.
        let cursor = rlord_core::agents::transcript::CursorState {
            offset: 10,
            turns: 4,
            ..Default::default()
        };
        db.save_transcript_cursors(&[(src.clone(), cursor)])
            .unwrap();
        // The checker had noted the folder gone: cleared by the recovery.
        db.kv_set(&crate::recheck::folder_gone_key("s"), &r.wt)
            .unwrap();
        git_in(&r.repo, &["worktree", "remove", &r.wt]);
        let before = std::fs::read(&src).unwrap();
        let stored = src.to_string_lossy().into_owned();
        let p = plan(
            &s,
            Some(&stored),
            None,
            &json!({"how": "main"}),
            &r.projects,
            &History::default(),
        )
        .unwrap();
        let v = commit(&db, &p).unwrap();
        assert_eq!(v["conversation"], "copied");
        let new_dir = r.projects.join(claude::project_slug(&r.repo));
        let dest = new_dir.join("c-1.jsonl");
        assert_eq!(std::fs::read(&dest).unwrap(), before);
        assert_eq!(std::fs::read(&src).unwrap(), before, "the original stays");
        assert!(new_dir.join("c-1/subagents/agent-a.jsonl").is_file());
        let dest_s = dest.to_string_lossy().into_owned();
        let carried = db.transcript_cursors_for(&[&dest_s]).unwrap();
        assert_eq!(carried.len(), 1, "the read position carried");
        assert_eq!((carried[0].1.offset, carried[0].1.turns), (10, 4));
        assert_eq!(
            db.kv_get(&crate::recheck::folder_gone_key("s")).unwrap(),
            None
        );
        assert_eq!(
            db.transcript_source("s").unwrap().as_deref(),
            Some(dest.to_string_lossy().as_ref())
        );
        let s = db.resolve_ref("s").unwrap();
        assert_eq!(s.project_path, r.repo);
        let dest_s = dest.to_string_lossy().into_owned();
        assert_eq!(
            moves::restart_place(&r.projects, &s, Some(&dest_s)),
            moves::Restart::AsIs
        );
        // Its hooks there aren't taken for another move.
        let hook = json!({"session_id": "c-1", "cwd": r.repo, "transcript_path": dest_s});
        assert_eq!(moves::from_hook(&s, &hook), None);
    }
}
