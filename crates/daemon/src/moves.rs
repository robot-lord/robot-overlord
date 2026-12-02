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
//! (`session_move`). Every repoint changes rlord's record only: nothing in
//! an agent's own storage is moved, copied or written. Overlords are never
//! repointed (their folder is rlord's), and only Claude sessions follow a
//! move. (Rules: "Sessions that change folder" in `docs/architecture.md`.)

use std::path::{Path, PathBuf};

use anyhow::{bail, Result};
use serde_json::{json, Value};

use rlord_core::agents::{claude, Agent};
use rlord_core::db::Db;
use rlord_core::git;
use rlord_core::types::{now_ms, Session, Status};

use crate::methods::{p_str, refuse_overlord};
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
fn resolved(p: &str) -> String {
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
}

/// Whether conversation `id` is filed under `folder` in `projects`.
fn filed_under(projects: &Path, folder: &str, id: &str) -> bool {
    projects
        .join(claude::project_slug(&resolved(folder)))
        .join(format!("{id}.jsonl"))
        .is_file()
}

/// Where conversation `id` is on disk, and the folder it is filed for
/// (`import::claude_folder_of`): the stored transcript first (when it is
/// there and named for this id), then every project directory, newest
/// written first. The first with a folder wins. One `read_dir` and a stat
/// per project directory; a transcript is read only to find its folder.
fn find_conversation(projects: &Path, id: &str, stored: Option<&str>) -> Option<(PathBuf, String)> {
    let name = format!("{id}.jsonl");
    let stored = stored
        .map(PathBuf::from)
        .filter(|p| p.file_name().is_some_and(|n| n == name.as_str()) && p.is_file());
    let mut found = claude::transcripts_of_id_in(projects, id);
    found.sort_by_key(|(t, _)| std::cmp::Reverse(*t));
    stored
        .into_iter()
        .chain(found.into_iter().map(|(_, p)| p))
        .find_map(|p| rlord_core::import::claude_folder_of(&p).map(|f| (p, f)))
}

/// Before a restart of session `s` (not an overlord, not a fork still to
/// be made): where its conversation is. `projects`: Claude's projects
/// directory; `stored`: the transcript path its hooks last named.
///
/// 1. Filed under the row's folder, and the folder is there: as is.
/// 2. Else found elsewhere on disk: repoint to its folder, or refuse when
///    that folder is gone.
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
    if here && filed_under(projects, &s.project_path, id) {
        return Restart::AsIs;
    }
    match find_conversation(projects, id, stored) {
        Some((_, folder)) if Path::new(&folder).is_dir() => {
            if resolved(&folder) == resolved(&s.project_path) {
                Restart::AsIs
            } else {
                Restart::Moved(place_of(&folder))
            }
        }
        Some((_, folder)) => Restart::Refuse(filed_under_gone(s, &folder)),
        None if here => Restart::NoConversation,
        None => Restart::Refuse(format!(
            "{}'s folder {} is gone and it has no conversation on disk: \
             rlord move {} <path>, or archive it.",
            s.name, s.project_path, s.name
        )),
    }
}

/// A conversation filed under `folder`, which is gone.
fn filed_under_gone(s: &Session, folder: &str) -> String {
    format!(
        "{}'s conversation is filed under {folder}, which is gone. Put the folder \
         back (a removed worktree: git worktree add {folder} {}) and restart.",
        s.name,
        s.branch.as_deref().unwrap_or("<branch>")
    )
}

/// Any agent: a restart in a folder that isn't a directory is refused
/// (tmux would start the pane somewhere else). The message says what to do.
pub fn missing_folder(s: &Session) -> Option<String> {
    if Path::new(&s.project_path).is_dir() {
        return None;
    }
    Some(if s.agent == Agent::Claude.name() {
        format!(
            "{}'s folder {} is gone: rlord move {} <path>, or archive it.",
            s.name, s.project_path, s.name
        )
    } else {
        format!(
            "{}'s folder {} is gone: put it back and restart, or archive it.",
            s.name, s.project_path
        )
    })
}

/// Repoint session `s` at `place` and log it (`moved`: from, to, and
/// `by`: hook, restart, user or overlord).
pub fn apply(db: &Db, s: &Session, place: &Place, by: &str) -> Result<()> {
    db.set_place(
        &s.id,
        &place.project_path,
        place.repo_path.as_deref(),
        place.workspace_path.as_deref(),
        place.branch.as_deref(),
    )?;
    db.insert_event(
        &s.id,
        now_ms(),
        "moved",
        &json!({"from": s.project_path, "to": place.project_path, "by": by}).to_string(),
    )?;
    tracing::info!(session = %s.id, from = %s.project_path, to = %place.project_path, by, "session moved");
    Ok(())
}

/// `session.move {ref, path?, by?}`: repoint a session by hand.
pub fn session_move(db: &Db, params: &Value) -> Result<Value> {
    session_move_in(db, params, &claude::projects_dir())
}

/// `session_move` with Claude's projects directory given (tests).
pub(crate) fn session_move_in(db: &Db, params: &Value, projects: &Path) -> Result<Value> {
    let s = db.resolve_ref(p_str(params, "ref")?)?;
    refuse_overlord(&s, "moved")?;
    let by = match params["by"].as_str() {
        None => "user",
        Some(b @ ("user" | "overlord")) => b,
        Some(other) => bail!("by: user or overlord, not {other}"),
    };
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
    let stored = db.transcript_source(&s.id)?;
    let found = id.and_then(|id| find_conversation(projects, id, stored.as_deref()));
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
            Some((_, f)) if Path::new(f).is_dir() => resolved(f),
            Some((_, f)) => bail!(filed_under_gone(&s, f)),
            None => bail!(
                "{}'s conversation isn't on disk: give its folder (rlord move {} <path>)",
                s.name,
                s.name
            ),
        },
    };
    let here = id.is_some_and(|id| filed_under(projects, &path, id))
        || found.as_ref().is_some_and(|(_, f)| resolved(f) == path);
    if !here {
        if let Some((_, f)) = &found {
            bail!(
                "{}'s conversation is filed under {f}: rlord move {} {f}",
                s.name,
                s.name
            );
        }
    }
    // A running session only has its record corrected: it can't be
    // pointed where its conversation isn't.
    if !here && s.status != Status::Stopped {
        bail!("{} is running: stop it first", s.name);
    }
    let place = place_of(&path);
    apply(db, &s, &place, by)?;
    Ok(json!({
        "moved": s.id,
        "name": s.name,
        "from": s.project_path,
        "to": place.project_path,
        "branch": place.branch,
        // (none: its next start is a new conversation under the same id.)
        "conversation": if here { "here" } else { "none" },
    }))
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

    #[test]
    fn a_restart_refuses_when_the_conversations_folder_is_gone() {
        let d = dirs();
        let db = Db::open_in_memory().unwrap();
        let gone = format!("{}/.worktrees/gone", d.a);
        let s = mk(&db, "s", "claude", Some("c-1"), &d.a, "");
        transcript(&d.projects, &gone, "c-1");
        match restart_place(&d.projects, &s, None) {
            Restart::Refuse(m) => {
                assert!(m.contains(&gone), "{m}");
                assert!(
                    m.contains(&format!("git worktree add {gone} feat/b")),
                    "{m}"
                );
            }
            other => panic!("expected a refusal, got {other:?}"),
        }
    }

    #[test]
    fn a_restart_refuses_a_missing_folder_with_no_conversation() {
        let d = dirs();
        let db = Db::open_in_memory().unwrap();
        let gone = format!("{}/gone", d.a);
        let s = mk(&db, "s", "claude", Some("c-1"), &gone, "");
        match restart_place(&d.projects, &s, None) {
            Restart::Refuse(m) => assert!(m.contains("rlord move s <path>"), "{m}"),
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
        let at = |p: &Path, secs: u64| {
            let t = std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs);
            std::fs::File::options()
                .write(true)
                .open(p)
                .unwrap()
                .set_modified(t)
                .unwrap();
        };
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
            json!({"from": d.a, "to": d.b, "by": "overlord"})
        );
        // Nothing on disk and no path: refused.
        mk(&db, "n", "claude", Some("c-9"), &d.a, "");
        assert!(mv("n", None)
            .unwrap_err()
            .to_string()
            .contains("isn't on disk"));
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
