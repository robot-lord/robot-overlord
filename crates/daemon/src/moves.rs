//! Sessions that change folder. A session's folder is where its agent
//! files the conversation, not where its shell is: for Claude, the project
//! folder its transcript sits under (`claude --resume` looks there). Claude
//! can move itself (into another worktree, same conversation id), so rlord
//! follows it, by plain code from two signals:
//!
//! - its hooks (`from_hook`, while it runs): a transcript filed under
//!   another project folder than the row's;
//! - a look on disk at restart (`restart_place`): the conversation found
//!   where Claude filed it, or the restart refused when that folder is gone.
//!
//! `rlord move` and the overlord's `move_session` repoint by hand
//! (`session_move`). Following a move changes rlord's record only: nothing
//! in an agent's own storage is moved, copied or written. The one place
//! rlord writes there is a recovery to another folder (`recover.rs`),
//! which copies a Claude transcript and never deletes or edits the
//! original. Overlords are never repointed (their folder is rlord's), and
//! only Claude sessions follow a move. Every repoint is kept in the
//! session's folder history (`session_folders`, `apply_as`). A folder that
//! is gone is marked on the list (`annotate_folders`), never stored.
//! (Rules: "Sessions that change folder" in `docs/architecture.md`.)

use std::path::{Path, PathBuf};

use anyhow::{bail, Result};
use serde_json::{json, Value};

use rlord_core::agents::{claude, Agent};
use rlord_core::db::Db;
use rlord_core::git;
use rlord_core::types::{now_ms, Session, Status};

use crate::methods::refuse_overlord;
use crate::overlord::is_overlord_role;

/// Where a session lives: its folder, and the repo, worktree and branch
/// that come with it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    pub project_path: String,
    /// Main repo root (`git::main_repo_root`).
    pub repo_path: Option<String>,
    /// The linked worktree's top folder, when the folder is in one.
    pub workspace_path: Option<String>,
    pub branch: Option<String>,
}

/// The place of `folder`, from git (a folder outside a repo: no repo,
/// worktree or branch). Runs git: not on a hot path.
pub fn place_of(folder: &str) -> Place {
    let repo = git::main_repo_root(folder);
    let top = git::repo_root(folder).map(|t| resolved(&t));
    let workspace_path = match (&repo, top) {
        (Some(main), Some(top)) if *main != top => Some(top),
        _ => None,
    };
    Place {
        project_path: folder.to_string(),
        repo_path: repo,
        workspace_path,
        branch: git::checked_out_branch(folder),
    }
}

/// `p` resolved (symlinks, `..`), as Claude's own working directory is;
/// as given when it can't be (gone).
pub(crate) fn resolved(p: &str) -> String {
    std::fs::canonicalize(p)
        .map(|r| r.to_string_lossy().into_owned())
        .unwrap_or_else(|_| p.to_string())
}

/// Whether session `s` is one whose folder follows its conversation: a
/// Claude session, not an overlord.
fn follows(s: &Session) -> bool {
    s.agent == Agent::Claude.name() && !is_overlord_role(&s.role)
}

/// A move seen in a hook (`from_hook`, worked out before the DB lock):
/// applied only if the row is still at `from` when the hook is ingested.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookMove {
    pub from: String,
    pub to: Place,
}

/// The folder Claude session `s` has moved to, from a hook's payload: its
/// `transcript_path` is filed under another project folder than the row's,
/// and that folder is an ancestor of the hook's `cwd` (the slug is lossy:
/// `cwd` gives the candidates) and a directory. A `cd` into a subfolder or
/// another repo changes `cwd` but not where Claude files the transcript:
/// no move. None also for an overlord, another agent, another
/// conversation, and while the shell is outside the new folder (a later
/// hook, or the restart look, settles it).
pub fn from_hook(s: &Session, payload: &Value) -> Option<String> {
    if !follows(s) {
        return None;
    }
    if let (Some(cur), Some(sid)) = (s.agent_session.as_deref(), payload["session_id"].as_str()) {
        if cur != sid {
            return None;
        }
    }
    let tp = Path::new(payload["transcript_path"].as_str()?);
    let slug = tp.parent()?.file_name()?.to_str()?;
    if claude::project_slug(&s.project_path) == slug
        || claude::project_slug(&resolved(&s.project_path)) == slug
    {
        return None;
    }
    let cwd = resolved(payload["cwd"].as_str()?);
    let folder = claude::folder_for(&cwd, slug)?;
    Path::new(&folder).is_dir().then_some(folder)
}

/// `folder_gone: true` on each listed row whose folder isn't a directory
/// (a removed worktree, a deleted folder). Computed, never stored: it
/// clears by itself when the folder comes back. Not a status. Archived
/// rows and overlords are skipped. One stat per row; no git, and never
/// under the DB lock (`annotate_status`).
pub fn annotate_folders(rows: &mut [Value]) {
    for r in rows {
        let skip = !r["archived_at"].is_null() || r["role"].as_str().is_some_and(is_overlord_role);
        let gone = !skip
            && r["project_path"]
                .as_str()
                .is_some_and(|p| !p.is_empty() && !Path::new(p).is_dir());
        if gone {
            r["folder_gone"] = json!(true);
        }
    }
}

/// What a restart does about the session's folder (`restart_place`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Restart {
    /// Start where the row says.
    AsIs,
    /// The folder is there, but no conversation of it is on disk anywhere
    /// (never written, or Claude cleaned it up): a new one starts under the
    /// same id, as before. The restart says so in its event.
    NoConversation,
    /// The conversation is filed under another folder: repoint there first.
    Moved(Place),
    /// Don't start: the message says why and what to do.
    Refuse(String),
    /// Don't start: the folder it needs (`folder`: the row's, or the one
    /// its conversation is filed under) is gone. A `folder_gone` error
    /// (`gone_error`), which clients answer with the recovery options.
    Gone { folder: String, why: String },
}

/// A refusal because session `s`'s `folder` is gone, as a typed error
/// (`rpc::Coded`, code `folder_gone`): clients offer the recovery
/// (`session.get`'s `folder_recovery`, `session.move {how}`).
pub fn gone_error(s: &Session, folder: &str, why: String) -> anyhow::Error {
    crate::rpc::Coded::new(
        why,
        json!({
            "code": "folder_gone", "session": s.id, "name": s.name,
            "agent": s.agent, "folder": folder,
        }),
    )
    .into()
}

/// Conversation `id`'s transcripts on disk, the likeliest current one
/// first: the stored one (the path its hooks last named, when it is there
/// and named for this id), then every project directory's copy, newest
/// written first. One `read_dir` and a stat per project directory; no
/// file is read.
fn transcripts(projects: &Path, id: &str, stored: Option<&str>) -> Vec<PathBuf> {
    let name = format!("{id}.jsonl");
    let stored = stored
        .map(PathBuf::from)
        .filter(|p| p.file_name().is_some_and(|n| n == name.as_str()) && p.is_file());
    let mut found = claude::transcripts_of_id_in(projects, id);
    found.sort_by_key(|(t, _)| std::cmp::Reverse(*t));
    let rest = found
        .into_iter()
        .map(|(_, p)| p)
        .filter(|p| stored.as_ref() != Some(p));
    stored.clone().into_iter().chain(rest).collect()
}

/// Conversation `id`'s current transcript (`transcripts`' first: the
/// stored one, else the newest copy) and the folder it is filed for, if
/// that can be told: a `cwd` in it matching its directory
/// (`import::claude_folder_of`), else an ancestor of one of its `cwd`s
/// that does (`claude::folder_for`). Never an older copy: its folder
/// would be a stale one. A transcript is read only to find its folder.
pub(crate) fn find_conversation(
    projects: &Path,
    id: &str,
    stored: Option<&str>,
) -> Option<(PathBuf, Option<String>)> {
    let t = transcripts(projects, id, stored).into_iter().next()?;
    let folder = rlord_core::import::claude_folder_of(&t).or_else(|| {
        let slug = t.parent()?.file_name()?.to_str()?;
        let (head, tail) = rlord_core::agents::transcript::read_head_tail(&t);
        head.iter()
            .chain(tail.iter())
            .filter_map(|v| v["cwd"].as_str())
            .find_map(|c| claude::folder_for(c, slug))
    });
    Some((t, folder))
}

/// A current transcript whose folder can't be told.
fn unknown_folder(s: &Session, t: &Path) -> String {
    format!(
        "{}'s conversation {} doesn't say which folder it belongs to: \
         rlord move {} <its folder>",
        s.name,
        t.display(),
        s.name
    )
}

/// Before a restart of session `s` (not an overlord, not a fork still to
/// be made): where its conversation is. `projects`: Claude's projects
/// directory; `stored`: the transcript path its hooks last named. Reads
/// the disk (and git, for a move): never under the DB lock (`prepare`).
///
/// 1. Its current transcript (the stored one, else the newest copy) is
///    under the row's folder, and the folder is there: as is. (Not just
///    any copy there: after a move missed while rlord was down, an older
///    one may be left under the old folder.)
/// 2. Else found on disk: repoint to its folder, or refuse when that
///    folder is gone.
/// 3. Nowhere: a new conversation under the same id when the folder is
///    there; refused when it is gone.
///
/// Only Claude sessions with a conversation bound by rlord; the others are
/// as is here (`missing_folder` checks every agent's folder).
pub fn restart_place(projects: &Path, s: &Session, stored: Option<&str>) -> Restart {
    if !follows(s) {
        return Restart::AsIs;
    }
    let Some(id) = s
        .agent_session
        .as_deref()
        .filter(|_| s.agent_session_trust != "scavenged")
    else {
        return Restart::AsIs;
    };
    let here = Path::new(&s.project_path).is_dir();
    let row_dir = projects.join(claude::project_slug(&resolved(&s.project_path)));
    let in_row = |t: &PathBuf| t.parent() == Some(row_dir.as_path());
    // (The common case, with no look through every project directory: the
    // stored transcript is there, under the row's folder.)
    let stored_here = stored
        .map(PathBuf::from)
        .filter(|p| {
            p.file_name()
                .is_some_and(|n| n == format!("{id}.jsonl").as_str())
        })
        .is_some_and(|p| in_row(&p) && p.is_file());
    if here && stored_here {
        return Restart::AsIs;
    }
    let found = find_conversation(projects, id, stored);
    if here && found.as_ref().is_some_and(|(t, _)| in_row(t)) {
        return Restart::AsIs;
    }
    let found = match found {
        Some((t, None)) => return Restart::Refuse(unknown_folder(s, &t)),
        Some((t, Some(f))) => Some((t, f)),
        None => None,
    };
    match found {
        Some((_, folder)) if Path::new(&folder).is_dir() => {
            if resolved(&folder) == resolved(&s.project_path) {
                Restart::AsIs
            } else {
                Restart::Moved(place_of(&folder))
            }
        }
        Some((t, folder)) => Restart::Gone {
            why: filed_under_gone(s, &t, &folder),
            folder,
        },
        None if here => Restart::NoConversation,
        None => Restart::Gone {
            folder: s.project_path.clone(),
            why: format!(
                "{}'s folder {} is gone and it has no conversation on disk: \
                 rlord move {} --recreate, rlord move {} <path>, or archive it.",
                s.name, s.project_path, s.name, s.name
            ),
        },
    }
}

/// A restart's look at the session's folder, made before the DB lock
/// (`Daemon::restart_look`): taken only if the row is still where it was.
#[derive(Debug, Clone)]
pub struct Prepared {
    pub id: String,
    pub from: String,
    pub outcome: Restart,
    /// A Codex session whose thread was indexed in another folder than
    /// the row's (it was recovered elsewhere): its resume answers Codex's
    /// working-directory question with this folder (`codex::FORK_CWD`).
    pub codex_elsewhere: bool,
}

/// `restart_place` for session `s` as read (outside the DB lock).
pub fn prepare(projects: &Path, s: &Session, stored: Option<&str>) -> Prepared {
    prepare_with(projects, None, s, stored)
}

/// `prepare`, with Codex's home to look up a Codex session's thread folder
/// in (None: not looked up).
pub fn prepare_with(
    projects: &Path,
    codex_home: Option<&Path>,
    s: &Session,
    stored: Option<&str>,
) -> Prepared {
    Prepared {
        id: s.id.clone(),
        from: s.project_path.clone(),
        outcome: restart_place(projects, s, stored),
        codex_elsewhere: codex_home.is_some_and(|h| codex_elsewhere(h, s)),
    }
}

/// Whether Codex session `s`'s thread was started in another folder than
/// the row's (its rollout's `cwd`): `codex resume` would ask which one to
/// use. False when that can't be told. Reads the rollout's first bytes.
pub fn codex_elsewhere(home: &Path, s: &Session) -> bool {
    use rlord_core::agents::codex;
    if s.agent != Agent::Codex.name() || s.agent_session_trust == "scavenged" {
        return false;
    }
    let Some(id) = s.agent_session.as_deref() else {
        return false;
    };
    codex::rollout_of(home, id)
        .and_then(|p| codex::rollout_cwd(&p))
        .is_some_and(|cwd| resolved(&cwd) != resolved(&s.project_path))
}

/// Session `s` as a restart starts it: repointed in memory only, and the
/// move to record once its pane is up (a restart that fails before
/// changes nothing).
#[derive(Debug)]
pub struct Settled {
    pub s: Session,
    /// (from, to): `apply` it after the pane starts.
    pub moved: Option<(String, Place)>,
    /// No conversation on disk: a new one under the same id.
    pub no_conversation: bool,
}

/// Where a restart of session `s` runs, under the DB lock, writing
/// nothing: `look` when it was made for the row as it is (else the look
/// is made here, the slow way), a refusal as an error, and every agent's
/// missing-folder check. Overlords as they are (their folder is rlord's);
/// a fork still to be made (`refork`) only gets the folder check.
pub(crate) fn settle_restart(
    db: &Db,
    s: Session,
    refork: bool,
    look: Option<&Prepared>,
    projects: &Path,
) -> Result<Settled> {
    let mut out = Settled {
        s,
        moved: None,
        no_conversation: false,
    };
    if is_overlord_role(&out.s.role) {
        return Ok(out);
    }
    if !refork {
        let outcome = match look.filter(|l| l.id == out.s.id && l.from == out.s.project_path) {
            Some(l) => l.outcome.clone(),
            None => {
                let stored = db.transcript_source(&out.s.id)?;
                restart_place(projects, &out.s, stored.as_deref())
            }
        };
        match outcome {
            Restart::AsIs => {}
            Restart::NoConversation => out.no_conversation = true,
            Restart::Moved(place) => {
                let from = out.s.project_path.clone();
                out.s.project_path = place.project_path.clone();
                out.s.repo_path = place.repo_path.clone();
                out.s.workspace_path = place.workspace_path.clone();
                out.s.branch = place.branch.clone();
                out.moved = Some((from, place));
            }
            Restart::Refuse(why) => bail!(why),
            Restart::Gone { folder, why } => return Err(gone_error(&out.s, &folder, why)),
        }
    }
    if let Some(why) = missing_folder(&out.s) {
        return Err(gone_error(&out.s, &out.s.project_path, why));
    }
    Ok(out)
}

/// The branch conversation `transcript` was last on in `folder` (Claude
/// records `gitBranch` with each line): the newest line from that folder
/// naming one, in the head and tail read. None when none does.
pub(crate) fn branch_in(transcript: &Path, folder: &str) -> Option<String> {
    let (head, tail) = rlord_core::agents::transcript::read_head_tail(transcript);
    tail.iter()
        .rev()
        .chain(head.iter().rev())
        .filter(|v| v["cwd"].as_str() == Some(folder))
        .find_map(|v| v["gitBranch"].as_str())
        .filter(|b| !b.is_empty() && *b != "HEAD")
        .map(str::to_string)
}

/// The conversation `transcript` is filed under `folder`, which is gone:
/// how to put it back, with that folder's branch when the transcript says.
fn filed_under_gone(s: &Session, transcript: &Path, folder: &str) -> String {
    let how = match branch_in(transcript, folder) {
        Some(b) => format!("git worktree add {folder} {b}"),
        None => {
            format!("git worktree add {folder} <its branch>; its conversation doesn't say which")
        }
    };
    format!(
        "{}'s conversation is filed under {folder}, which is gone. Put the folder \
         back (rlord move {} --recreate; by hand: {how}) and restart.",
        s.name, s.name
    )
}

/// Any agent: a restart in a folder that isn't a directory is refused
/// (tmux would start the pane somewhere else). The message says what to
/// do: put it back, continue elsewhere (not OpenCode: its server keeps
/// the folder), or archive it (`recover.rs`).
pub fn missing_folder(s: &Session) -> Option<String> {
    if Path::new(&s.project_path).is_dir() {
        return None;
    }
    Some(if s.agent == Agent::OpenCode.name() {
        format!(
            "{}'s folder {} is gone: put it back (rlord move {} --recreate) and restart, \
             or archive it.",
            s.name, s.project_path, s.name
        )
    } else {
        format!(
            "{}'s folder {} is gone: rlord move {} --recreate, rlord move {} <path>, \
             or archive it.",
            s.name, s.project_path, s.name, s.name
        )
    })
}

/// Repoint session `id` (at `from` until now) at `place`, where its agent
/// moved it, and log it (`moved`: from, to, `by`: hook, restart, user or
/// overlord, and `why`: moved).
pub fn apply(db: &Db, id: &str, from: &str, place: &Place, by: &str) -> Result<()> {
    apply_as(db, id, from, place, None, "moved", by)
}

/// `apply` with why it moved (`moved`, `recreated`: its worktree put back,
/// `relocated`: its conversation copied to another folder) and the commit
/// it starts at, when known. The folder history and the event in one
/// transaction.
pub fn apply_as(
    db: &Db,
    id: &str,
    from: &str,
    place: &Place,
    head: Option<&str>,
    why: &str,
    by: &str,
) -> Result<()> {
    apply_with(db, id, from, place, head, why, by, false)
}

/// `apply_as`; `auto`: a recovery rlord made by itself at a restart (its
/// `moved` event says so).
#[allow(clippy::too_many_arguments)]
pub(crate) fn apply_with(
    db: &Db,
    id: &str,
    from: &str,
    place: &Place,
    head: Option<&str>,
    why: &str,
    by: &str,
    auto: bool,
) -> Result<()> {
    let ts = now_ms();
    db.atomically(|| {
        db.set_place(
            id,
            &rlord_core::db::NewPlace {
                project_path: &place.project_path,
                repo_path: place.repo_path.as_deref(),
                workspace_path: place.workspace_path.as_deref(),
                branch: place.branch.as_deref(),
                head,
            },
            why,
            by,
            ts,
        )?;
        // Also where it works now (`places`): the new folder's checkout,
        // when it is in a repo.
        if let Some(repo) = place.repo_path.as_deref() {
            let top = place.workspace_path.as_deref().unwrap_or(repo);
            db.note_place(
                id,
                &rlord_core::db::PlaceSeen {
                    path: top,
                    branch: place.branch.as_deref().unwrap_or(""),
                    repo_path: Some(repo),
                    head,
                    source: by,
                    why: None,
                },
                ts,
            )?;
        }
        // rlord's place note said where a recovery put it: no longer so
        // (a recovery writes its own after this, `recover::commit`).
        db.context_delete_source(id, crate::context::PLACE_SOURCE)?;
        // (A gone folder noted by the checker belongs to the old place:
        // no `folder_back` for the new one.)
        db.kv_delete(&crate::recheck::folder_gone_key(id))?;
        let mut e = json!({"from": from, "to": place.project_path, "by": by, "why": why});
        if auto {
            e["auto"] = json!(true);
        }
        db.insert_event(id, ts, "moved", &e.to_string())
    })?;
    tracing::info!(session = %id, from, to = %place.project_path, by, why, "session moved");
    Ok(())
}

/// A `session.move` worked out before the DB lock (`plan_move`), applied
/// under it (`commit_move`) only if the row is still as it was read.
#[derive(Debug, Clone)]
pub struct MovePlan {
    id: String,
    name: String,
    from: String,
    place: Place,
    /// Its conversation is filed under the new folder.
    here: bool,
    /// It is in that folder already: nothing is written.
    already: bool,
    by: String,
}

/// `session.move {ref, path?, by?}`, its slow part (the disk, git), for
/// session `s` as read with `stored` (its transcript path), outside the DB
/// lock. Claude sessions only; never an overlord. A path must be an
/// absolute folder; without one, the folder its conversation is filed
/// under. Refused: a conversation filed under another folder (named, or,
/// when that folder is gone, how to put it back), and a running session
/// unless its conversation is under the new folder (a correction).
pub fn plan_move(
    s: &Session,
    stored: Option<&str>,
    params: &Value,
    projects: &Path,
) -> Result<MovePlan> {
    refuse_overlord(s, "moved")?;
    let by = by_of(params)?;
    if s.agent != Agent::Claude.name() {
        bail!(
            "{} is a {} session: rlord follows only Claude sessions' folders \
             (it can't change where {} keeps a conversation)",
            s.name,
            s.agent,
            s.agent
        );
    }
    let id = s
        .agent_session
        .as_deref()
        .filter(|_| s.agent_session_trust != "scavenged");
    let found = id.and_then(|id| find_conversation(projects, id, stored));
    let path = match params["path"]
        .as_str()
        .map(str::trim)
        .filter(|p| !p.is_empty())
    {
        Some(p) => {
            if !Path::new(p).is_absolute() {
                bail!("{p}: give an absolute path");
            }
            if !Path::new(p).is_dir() {
                bail!("{p} is not a folder");
            }
            resolved(p)
        }
        None => match &found {
            Some((_, Some(f))) if Path::new(f).is_dir() => resolved(f),
            Some((t, Some(f))) => return Err(gone_error(s, f, filed_under_gone(s, t, f))),
            Some((t, None)) => bail!(unknown_folder(s, t)),
            None => bail!(
                "{}'s conversation isn't on disk: give its folder (rlord move {} <path>)",
                s.name,
                s.name
            ),
        },
    };
    // (By its current transcript, as a restart goes: an older copy under
    // the path doesn't count.)
    let path_dir = projects.join(claude::project_slug(&path));
    let here = found.as_ref().is_some_and(|(t, f)| {
        f.as_deref().is_some_and(|f| resolved(f) == path) || t.parent() == Some(path_dir.as_path())
    });
    if !here {
        match &found {
            // (Claude resumes it only from that folder: moving the record
            // elsewhere would strand it.)
            Some((_, Some(f))) if Path::new(f).is_dir() => bail!(
                "{}'s conversation is filed under {f}: rlord move {} {f}",
                s.name,
                s.name
            ),
            Some((t, Some(f))) => return Err(gone_error(s, f, filed_under_gone(s, t, f))),
            Some((t, None)) => bail!(unknown_folder(s, t)),
            None => {}
        }
    }
    // Already there: nothing to write.
    if path == resolved(&s.project_path) {
        return Ok(MovePlan {
            id: s.id.clone(),
            name: s.name.clone(),
            from: s.project_path.clone(),
            place: Place {
                project_path: path,
                repo_path: s.repo_path.clone(),
                workspace_path: s.workspace_path.clone(),
                branch: s.branch.clone(),
            },
            here,
            already: true,
            by: by.to_string(),
        });
    }
    // A running session only has its record corrected: it can't be
    // pointed where its conversation isn't.
    if !here && s.status != Status::Stopped {
        bail!("{} is running: stop it first", s.name);
    }
    Ok(MovePlan {
        id: s.id.clone(),
        name: s.name.clone(),
        from: s.project_path.clone(),
        place: place_of(&path),
        here,
        already: false,
        by: by.to_string(),
    })
}

/// Who a `session.move` is by (`by`: user, the default, overlord or
/// session).
pub(crate) fn by_of(params: &Value) -> Result<&str> {
    Ok(match params["by"].as_str() {
        None => "user",
        Some(b @ ("user" | "overlord" | "session")) => b,
        Some(other) => bail!("by: user, overlord or session, not {other}"),
    })
}

/// Apply a `plan_move` under the DB lock, if the session is still where
/// and as it was when planned.
pub fn commit_move(db: &Db, plan: &MovePlan) -> Result<Value> {
    let s = db.resolve_ref(&plan.id)?;
    if plan.already {
        return Ok(json!({
            "already": true,
            "name": s.name,
            "to": s.project_path,
            "branch": s.branch,
            "conversation": if plan.here { "here" } else { "none" },
        }));
    }
    if s.project_path != plan.from || (!plan.here && s.status != Status::Stopped) {
        bail!("{} changed meanwhile: try again", plan.name);
    }
    apply(db, &s.id, &plan.from, &plan.place, &plan.by)?;
    Ok(json!({
        "moved": s.id,
        "name": s.name,
        "from": plan.from,
        "to": plan.place.project_path,
        "branch": plan.place.branch,
        // (none: its next start is a new conversation under the same id.)
        "conversation": if plan.here { "here" } else { "none" },
    }))
}

/// `plan_move` then `commit_move` in one go, with Claude's projects
/// directory given (tests).
#[cfg(test)]
pub(crate) fn session_move_in(db: &Db, params: &Value, projects: &Path) -> Result<Value> {
    let s = db.resolve_ref(crate::methods::p_str(params, "ref")?)?;
    let stored = db.transcript_source(&s.id)?;
    let plan = plan_move(&s, stored.as_deref(), params, projects)?;
    commit_move(db, &plan)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rlord_core::db::NewSession;

    /// A session in the test DB at folder `dir`, bound to conversation
    /// `conv`.
    fn mk(db: &Db, id: &str, agent: &str, conv: Option<&str>, dir: &str, role: &str) -> Session {
        db.insert_session(&NewSession {
            id,
            name: id,
            agent,
            agent_session: conv,
            project_path: dir,
            tmux_session: None,
            launch_spec: "{}",
            created_at: 1,
            repo_path: None,
            workspace_path: None,
            branch: Some("feat/b"),
            role,
        })
        .unwrap();
        db.resolve_ref(id).unwrap()
    }

    /// A transcript of conversation `id` filed for folder `cwd` (its
    /// lines name `cwd`).
    fn transcript(projects: &Path, cwd: &str, id: &str) -> PathBuf {
        let dir = projects.join(claude::project_slug(cwd));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join(format!("{id}.jsonl"));
        let line = json!({"type": "user", "cwd": cwd, "message": {"content": "hi"}});
        std::fs::write(&p, format!("{line}\n")).unwrap();
        p
    }

    /// Set file `p`'s last-written time to `secs` after the epoch.
    fn at(p: &Path, secs: u64) {
        let t = std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs);
        std::fs::File::options()
            .write(true)
            .open(p)
            .unwrap()
            .set_modified(t)
            .unwrap();
    }

    /// Temp folders: `a` and `b` (both there), and Claude's projects dir.
    struct Dirs {
        _tmp: tempfile::TempDir,
        a: String,
        b: String,
        projects: PathBuf,
    }

    fn dirs() -> Dirs {
        let tmp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(tmp.path()).unwrap();
        let a = root.join("r");
        let b = root.join("r/.worktrees/b");
        std::fs::create_dir_all(b.join("src")).unwrap();
        Dirs {
            a: a.to_string_lossy().into_owned(),
            b: b.to_string_lossy().into_owned(),
            projects: root.join("projects"),
            _tmp: tmp,
        }
    }

    fn hook(d: &Dirs, filed_for: &str, cwd: &str) -> Value {
        json!({
            "session_id": "c-1",
            "cwd": cwd,
            "transcript_path": d.projects.join(claude::project_slug(filed_for))
                .join("c-1.jsonl").to_string_lossy(),
        })
    }

    /// A Codex thread started in another folder than the row's (a
    /// recovery moved it): its resume gets told to use the row's folder.
    #[test]
    fn a_codex_thread_from_another_folder_is_noticed() {
        let d = dirs();
        let db = Db::open_in_memory().unwrap();
        let home = d.projects.join("codex");
        let day = home.join("sessions/2026/12/14");
        std::fs::create_dir_all(&day).unwrap();
        let meta = json!({"type": "session_meta", "payload": {"id": "t-1", "cwd": d.a}});
        std::fs::write(
            day.join("rollout-2026-12-14T10-00-00-t-1.jsonl"),
            format!("{meta}\n"),
        )
        .unwrap();
        let here = mk(&db, "h", "codex", Some("t-1"), &d.a, "");
        let moved = mk(&db, "m", "codex", Some("t-1"), &d.b, "");
        assert!(!codex_elsewhere(&home, &here));
        assert!(codex_elsewhere(&home, &moved));
        assert!(prepare_with(&d.projects, Some(&home), &moved, None).codex_elsewhere);
        assert!(!prepare(&d.projects, &moved, None).codex_elsewhere);
        // Not Codex, or no thread found: no.
        let cl = mk(&db, "c", "claude", Some("t-1"), &d.b, "");
        assert!(!codex_elsewhere(&home, &cl));
        let other = mk(&db, "o", "codex", Some("t-9"), &d.b, "");
        assert!(!codex_elsewhere(&home, &other));
    }

    #[test]
    fn a_row_whose_folder_is_gone_is_marked() {
        let d = dirs();
        let gone = format!("{}/gone", d.a);
        let mut rows = vec![
            json!({"id": "here", "project_path": d.b, "role": ""}),
            json!({"id": "gone", "project_path": gone, "role": ""}),
            json!({"id": "arch", "project_path": gone, "role": "", "archived_at": 5}),
            json!({"id": "o", "project_path": gone, "role": crate::overlord::ROLE}),
        ];
        annotate_folders(&mut rows);
        let marked: Vec<&str> = rows
            .iter()
            .filter(|r| r["folder_gone"] == true)
            .map(|r| r["id"].as_str().unwrap())
            .collect();
        assert_eq!(marked, ["gone"]);
    }

    #[test]
    fn a_cd_into_a_subfolder_is_not_a_move() {
        let d = dirs();
        let db = Db::open_in_memory().unwrap();
        let s = mk(&db, "s", "claude", Some("c-1"), &d.b, "");
        assert_eq!(
            from_hook(&s, &hook(&d, &d.b, &format!("{}/src", d.b))),
            None
        );
    }

    #[test]
    fn a_visit_to_another_repo_is_not_a_move() {
        let d = dirs();
        let db = Db::open_in_memory().unwrap();
        let s = mk(&db, "s", "claude", Some("c-1"), &d.a, "");
        // The shell is in b, the transcript still under a's slug.
        assert_eq!(from_hook(&s, &hook(&d, &d.a, &d.b)), None);
    }

    #[test]
    fn a_transcript_under_another_folder_is_a_move() {
        let d = dirs();
        let db = Db::open_in_memory().unwrap();
        let s = mk(&db, "s", "claude", Some("c-1"), &d.a, "");
        assert_eq!(
            from_hook(&s, &hook(&d, &d.b, &format!("{}/src", d.b))),
            Some(d.b.clone())
        );
        // Another conversation's hook: not this session's move.
        let mut other = hook(&d, &d.b, &d.b);
        other["session_id"] = json!("c-9");
        assert_eq!(from_hook(&s, &other), None);
        // Not Claude: never followed.
        let cx = mk(&db, "cx", "codex", Some("c-1"), &d.a, "");
        assert_eq!(from_hook(&cx, &hook(&d, &d.b, &d.b)), None);
    }

    #[test]
    fn a_move_waits_when_the_shell_is_elsewhere() {
        let d = dirs();
        let db = Db::open_in_memory().unwrap();
        let s = mk(&db, "s", "claude", Some("c-1"), &d.a, "");
        assert_eq!(from_hook(&s, &hook(&d, &d.b, "/usr")), None);
        // The folder named isn't a directory (gone): nothing either.
        let gone = format!("{}/gone", d.a);
        assert_eq!(from_hook(&s, &hook(&d, &gone, &gone)), None);
    }

    #[test]
    fn a_restart_finds_the_conversation_where_claude_filed_it() {
        let d = dirs();
        let db = Db::open_in_memory().unwrap();
        let deleted = format!("{}/.worktrees/deleted", d.a);
        let s = mk(&db, "s", "claude", Some("c-1"), &deleted, "");
        transcript(&d.projects, &d.b, "c-1");
        match restart_place(&d.projects, &s, None) {
            Restart::Moved(p) => assert_eq!(p.project_path, d.b),
            other => panic!("expected a move, got {other:?}"),
        }
        // Where the row says, with the folder there: as is.
        let here = mk(&db, "h", "claude", Some("c-1"), &d.b, "");
        assert_eq!(restart_place(&d.projects, &here, None), Restart::AsIs);
    }

    /// A move missed while rlord was down leaves an older copy under the
    /// row's folder: the restart goes by the current transcript (the
    /// stored one, else the newest), not by that stale copy.
    #[test]
    fn a_stale_copy_under_the_old_folder_is_not_resumed() {
        let d = dirs();
        let db = Db::open_in_memory().unwrap();
        let s = mk(&db, "s", "claude", Some("c-1"), &d.a, "");
        let old = transcript(&d.projects, &d.a, "c-1");
        let new = transcript(&d.projects, &d.b, "c-1");
        at(&old, 1_000);
        at(&new, 2_000);
        let to = |stored: Option<&str>| match restart_place(&d.projects, &s, stored) {
            Restart::Moved(p) => p.project_path,
            other => panic!("expected a move, got {other:?}"),
        };
        // The newest copy, or the one its hooks named last.
        assert_eq!(to(None), d.b);
        assert_eq!(to(new.to_str()), d.b);
        // The hooks named the one under the row's folder: as is.
        assert_eq!(restart_place(&d.projects, &s, old.to_str()), Restart::AsIs);
    }

    /// A restart writes nothing before its pane starts: a move is made in
    /// memory and recorded only after (`Settled::moved`).
    #[test]
    fn a_restart_moves_the_record_only_once_its_pane_is_up() {
        let d = dirs();
        let db = Db::open_in_memory().unwrap();
        let deleted = format!("{}/.worktrees/deleted", d.a);
        let s = mk(&db, "s", "claude", Some("c-1"), &deleted, "");
        transcript(&d.projects, &d.b, "c-1");
        let look = prepare(&d.projects, &s, None);
        let settled = settle_restart(&db, s.clone(), false, Some(&look), &d.projects).unwrap();
        assert_eq!(settled.s.project_path, d.b);
        let (from, place) = settled.moved.unwrap();
        assert_eq!(
            (from.as_str(), place.project_path.as_str()),
            (deleted.as_str(), d.b.as_str())
        );
        assert_eq!(db.resolve_ref("s").unwrap().project_path, deleted);
        assert!(db.list_events("s", 10).unwrap().is_empty());
        // A look made for another place (the row moved since): made again.
        let mut stale = look.clone();
        stale.from = "/elsewhere".into();
        stale.outcome = Restart::AsIs;
        let again = settle_restart(&db, s.clone(), false, Some(&stale), &d.projects).unwrap();
        assert_eq!(again.s.project_path, d.b);
        // A fork still to be made: not looked up, only its folder checked,
        // refused with a `folder_gone` error.
        let e = settle_restart(&db, s, true, None, &d.projects).unwrap_err();
        let c = crate::rpc::Coded::of(&e).expect("a typed error");
        assert_eq!(
            (c.code(), c.data["folder"].as_str()),
            (Some("folder_gone"), Some(deleted.as_str()))
        );
    }

    #[test]
    fn a_restart_refuses_when_the_conversations_folder_is_gone() {
        let d = dirs();
        let db = Db::open_in_memory().unwrap();
        let gone = format!("{}/.worktrees/gone", d.a);
        let s = mk(&db, "s", "claude", Some("c-1"), &d.a, "");
        let t = transcript(&d.projects, &gone, "c-1");
        let refusal = || match restart_place(&d.projects, &s, None) {
            Restart::Gone { folder, why } => {
                assert_eq!(folder, gone);
                why
            }
            other => panic!("expected a refusal, got {other:?}"),
        };
        // The transcript doesn't say its branch: left out, and said so
        // (never the row's own branch, which is another folder's).
        let m = refusal();
        assert!(
            m.contains(&format!("git worktree add {gone} <its branch>")),
            "{m}"
        );
        assert!(!m.contains("feat/b"), "{m}");
        // It does: that folder's branch.
        let line = json!({"type": "user", "cwd": gone, "gitBranch": "feat/gone"});
        std::fs::write(&t, format!("{line}\n")).unwrap();
        let m = refusal();
        assert!(
            m.contains(&format!("git worktree add {gone} feat/gone")),
            "{m}"
        );
    }

    #[test]
    fn a_restart_refuses_a_missing_folder_with_no_conversation() {
        let d = dirs();
        let db = Db::open_in_memory().unwrap();
        let gone = format!("{}/gone", d.a);
        let s = mk(&db, "s", "claude", Some("c-1"), &gone, "");
        match restart_place(&d.projects, &s, None) {
            Restart::Gone { why, .. } => assert!(why.contains("rlord move s <path>"), "{why}"),
            other => panic!("expected a refusal, got {other:?}"),
        }
        // Every agent: a folder that is gone refuses the restart.
        let oc = mk(&db, "oc", "opencode", Some("o-1"), &gone, "");
        assert_eq!(restart_place(&d.projects, &oc, None), Restart::AsIs);
        assert!(missing_folder(&oc).unwrap().contains(&gone));
        assert!(missing_folder(&s).is_some());
        assert_eq!(missing_folder(&mk(&db, "t", "codex", None, &d.a, "")), None);
    }

    #[test]
    fn a_never_written_conversation_starts_as_before() {
        let d = dirs();
        let db = Db::open_in_memory().unwrap();
        let s = mk(&db, "s", "claude", Some("c-1"), &d.a, "");
        assert_eq!(
            restart_place(&d.projects, &s, None),
            Restart::NoConversation
        );
        // No conversation bound yet: as is.
        let u = mk(&db, "u", "claude", None, &d.a, "");
        assert_eq!(restart_place(&d.projects, &u, None), Restart::AsIs);
    }

    #[test]
    fn the_stored_transcript_wins_over_a_newer_copy() {
        let d = dirs();
        let db = Db::open_in_memory().unwrap();
        let s = mk(&db, "s", "claude", Some("c-1"), "/nonexistent/rlord-a", "");
        let c = format!("{}/c", d.a);
        std::fs::create_dir_all(&c).unwrap();
        let stored = transcript(&d.projects, &d.b, "c-1");
        // Written later: newer, but not the one the hooks named.
        let newer = transcript(&d.projects, &c, "c-1");
        at(&stored, 1_000);
        at(&newer, 2_000);
        let to = |stored: Option<&str>| match restart_place(&d.projects, &s, stored) {
            Restart::Moved(p) => p.project_path,
            other => panic!("expected a move, got {other:?}"),
        };
        assert_eq!(to(stored.to_str()), d.b);
        // Without it: the newest written.
        assert_eq!(to(None), c);
        // A stored path named for another conversation: not taken.
        let other = transcript(&d.projects, &d.b, "c-2");
        assert_eq!(to(other.to_str()), c);
    }

    #[test]
    fn a_place_reads_repo_branch_and_worktree() {
        let tmp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(tmp.path()).unwrap();
        let repo = root.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let git = |args: &[&str]| {
            let ok = std::process::Command::new("git")
                .arg("-C")
                .arg(&repo)
                .args(["-c", "user.name=t", "-c", "user.email=t@t"])
                .args(args)
                .output()
                .unwrap()
                .status
                .success();
            assert!(ok, "git {args:?}");
        };
        git(&["init", "-q", "-b", "main"]);
        git(&["commit", "-q", "--allow-empty", "-m", "one"]);
        let wt = root.join("repo/.worktrees/b");
        git(&[
            "worktree",
            "add",
            "-q",
            "-b",
            "feat/b",
            wt.to_str().unwrap(),
        ]);
        let r = repo.to_string_lossy().into_owned();
        let w = wt.to_string_lossy().into_owned();
        assert_eq!(
            place_of(&w),
            Place {
                project_path: w.clone(),
                repo_path: Some(r.clone()),
                workspace_path: Some(w.clone()),
                branch: Some("feat/b".into()),
            }
        );
        assert_eq!(
            place_of(&r),
            Place {
                project_path: r.clone(),
                repo_path: Some(r.clone()),
                workspace_path: None,
                branch: Some("main".into()),
            }
        );
        let plain = root.join("plain");
        std::fs::create_dir_all(&plain).unwrap();
        let p = plain.to_string_lossy().into_owned();
        assert_eq!(
            place_of(&p),
            Place {
                project_path: p.clone(),
                repo_path: None,
                workspace_path: None,
                branch: None,
            }
        );
    }

    #[test]
    fn move_checks_the_path_and_the_conversation() {
        let d = dirs();
        let db = Db::open_in_memory().unwrap();
        let mv = |r: &str, path: Option<&str>| {
            session_move_in(
                &db,
                &json!({"ref": r, "path": path, "by": "overlord"}),
                &d.projects,
            )
        };
        let gone = "/nonexistent/rlord-gone";
        mk(&db, "s", "claude", Some("c-1"), gone, "");
        db.set_status("s", Status::Stopped, 2).unwrap();
        // Not a folder: refused.
        assert!(mv("s", Some(gone)).is_err());
        let file = format!("{}/f.txt", d.a);
        std::fs::write(&file, "x").unwrap();
        assert!(mv("s", Some(&file))
            .unwrap_err()
            .to_string()
            .contains("not a folder"));
        assert!(mv("s", Some("rel/path")).is_err());
        // None anywhere: moved, and its next start is a new conversation.
        let v = mv("s", Some(&d.a)).unwrap();
        assert_eq!(
            (v["to"].as_str(), v["conversation"].as_str()),
            (Some(d.a.as_str()), Some("none"))
        );
        // Filed elsewhere: refused, naming where.
        transcript(&d.projects, &d.b, "c-1");
        let e = mv("s", Some(&d.a)).unwrap_err().to_string();
        assert!(e.contains(&format!("rlord move s {}", d.b)), "{e}");
        // Under the path given, or found without one: moved.
        let v = mv("s", None).unwrap();
        assert_eq!(
            (v["to"].as_str(), v["conversation"].as_str()),
            (Some(d.b.as_str()), Some("here"))
        );
        let s = db.resolve_ref("s").unwrap();
        assert_eq!(s.project_path, d.b);
        let ev = &db.list_events("s", 1).unwrap()[0];
        assert_eq!(ev.kind, "moved");
        assert_eq!(
            ev.payload,
            json!({"from": d.a, "to": d.b, "by": "overlord", "why": "moved"})
        );
        // Nothing on disk and no path: refused.
        mk(&db, "n", "claude", Some("c-9"), &d.a, "");
        assert!(mv("n", None)
            .unwrap_err()
            .to_string()
            .contains("isn't on disk"));
    }

    /// A conversation filed under a folder that is gone: moving the
    /// record elsewhere would strand it (Claude resumes it only from that
    /// folder), and so would "move it there"; the answer says to put the
    /// folder back.
    #[test]
    fn a_move_to_a_gone_folder_says_to_put_it_back() {
        let d = dirs();
        let db = Db::open_in_memory().unwrap();
        let gone = format!("{}/.worktrees/gone", d.a);
        mk(&db, "s", "claude", Some("c-1"), &d.a, "");
        db.set_status("s", Status::Stopped, 2).unwrap();
        transcript(&d.projects, &gone, "c-1");
        for path in [Some(d.b.as_str()), None] {
            let e = session_move_in(&db, &json!({"ref": "s", "path": path}), &d.projects)
                .unwrap_err()
                .to_string();
            assert!(
                e.contains(&format!("git worktree add {gone} <its branch>")),
                "{e}"
            );
            // (Put back, not moved elsewhere.)
            assert!(e.contains("rlord move s --recreate"), "{e}");
            assert!(!e.contains(&format!("rlord move s {}", d.b)), "{e}");
        }
    }

    /// A move goes by the current transcript (stored, else newest), as a
    /// restart does: an older copy under the path isn't "its conversation
    /// is there".
    #[test]
    fn a_move_to_a_stale_copy_is_refused() {
        let d = dirs();
        let db = Db::open_in_memory().unwrap();
        let c = format!("{}/c", d.a);
        std::fs::create_dir_all(&c).unwrap();
        mk(&db, "s", "claude", Some("c-1"), &d.a, "");
        db.set_status("s", Status::Idle, 2).unwrap();
        let old = transcript(&d.projects, &c, "c-1");
        let new = transcript(&d.projects, &d.b, "c-1");
        at(&old, 1_000);
        at(&new, 2_000);
        let e = session_move_in(&db, &json!({"ref": "s", "path": c}), &d.projects)
            .unwrap_err()
            .to_string();
        assert!(e.contains(&format!("filed under {}", d.b)), "{e}");
        assert_eq!(db.resolve_ref("s").unwrap().project_path, d.a);
    }

    /// The current copy's folder can't be told (no `cwd` in it under its
    /// folder): refused, never an older copy's folder instead.
    #[test]
    fn an_unreadable_current_copy_never_falls_back_to_an_older_one() {
        let d = dirs();
        let db = Db::open_in_memory().unwrap();
        mk(&db, "s", "claude", Some("c-1"), &d.a, "");
        db.set_status("s", Status::Stopped, 2).unwrap();
        let old = transcript(&d.projects, &d.b, "c-1");
        let dir = d
            .projects
            .join(claude::project_slug("/nonexistent/rlord-x"));
        std::fs::create_dir_all(&dir).unwrap();
        let new = dir.join("c-1.jsonl");
        let line = json!({"type": "user", "cwd": "/elsewhere/entirely"});
        std::fs::write(&new, format!("{line}\n")).unwrap();
        at(&old, 1_000);
        at(&new, 2_000);
        let s = db.resolve_ref("s").unwrap();
        match restart_place(&d.projects, &s, None) {
            Restart::Refuse(m) => assert!(m.contains("doesn't say which folder"), "{m}"),
            other => panic!("expected a refusal, got {other:?}"),
        }
        let e = session_move_in(&db, &json!({"ref": "s"}), &d.projects)
            .unwrap_err()
            .to_string();
        assert!(e.contains("doesn't say which folder"), "{e}");
        assert_eq!(db.resolve_ref("s").unwrap().project_path, d.a);
    }

    /// A move to the folder it is in already says so and writes nothing.
    #[test]
    fn a_move_to_where_it_is_writes_nothing() {
        let d = dirs();
        let db = Db::open_in_memory().unwrap();
        mk(&db, "s", "claude", Some("c-1"), &d.b, "");
        transcript(&d.projects, &d.b, "c-1");
        let v = session_move_in(&db, &json!({"ref": "s", "path": d.b}), &d.projects).unwrap();
        assert_eq!(v["already"], true);
        assert!(db.list_events("s", 10).unwrap().is_empty());
        let s = db.resolve_ref("s").unwrap();
        assert_eq!(s.branch.as_deref(), Some("feat/b"), "row untouched");
    }

    #[test]
    fn the_overlord_is_never_moved() {
        let d = dirs();
        let db = Db::open_in_memory().unwrap();
        let o = mk(&db, "o", "claude", Some("c-1"), &d.a, crate::overlord::ROLE);
        transcript(&d.projects, &d.b, "c-1");
        assert!(session_move_in(&db, &json!({"ref": "o", "path": d.b}), &d.projects).is_err());
        assert_eq!(from_hook(&o, &hook(&d, &d.b, &d.b)), None);
        assert_eq!(restart_place(&d.projects, &o, None), Restart::AsIs);
        assert_eq!(db.resolve_ref("o").unwrap().project_path, d.a);
    }

    #[test]
    fn a_running_session_moves_only_to_where_its_conversation_is() {
        let d = dirs();
        let db = Db::open_in_memory().unwrap();
        mk(&db, "s", "claude", Some("c-1"), &d.a, "");
        db.set_status("s", Status::Idle, 2).unwrap();
        // No conversation under the path: stop it first.
        let e = session_move_in(&db, &json!({"ref": "s", "path": d.b}), &d.projects)
            .unwrap_err()
            .to_string();
        assert!(e.contains("stop it first"), "{e}");
        // Its conversation is there: a correction, allowed.
        transcript(&d.projects, &d.b, "c-1");
        let v = session_move_in(&db, &json!({"ref": "s", "path": d.b}), &d.projects).unwrap();
        assert_eq!(v["conversation"], "here");
        assert_eq!(db.list_events("s", 1).unwrap()[0].payload["by"], "user");
    }

    #[test]
    fn only_claude_sessions_are_moved() {
        let d = dirs();
        let db = Db::open_in_memory().unwrap();
        for (id, agent) in [("oc", "opencode"), ("cx", "codex")] {
            mk(&db, id, agent, Some("t-1"), &d.a, "");
            db.set_status(id, Status::Stopped, 2).unwrap();
            let e = session_move_in(&db, &json!({"ref": id, "path": d.b}), &d.projects)
                .unwrap_err()
                .to_string();
            assert!(e.contains("only Claude"), "{e}");
            assert_eq!(db.resolve_ref(id).unwrap().project_path, d.a);
        }
    }
}
