//! Other session managers the user may be moving from. Plain code, no AI,
//! and read-only: rlord runs each manager's own listing commands (with a
//! time limit) and never stops or changes anything in it. It hands the
//! overlord raw facts (each conversation's session there, and a summary of
//! the whole setup); the overlord plans the move with the user. Nothing
//! here is applied to rlord's sessions by itself.
//!
//! Agent Deck is the first source: `agent-deck list --json -all` lists
//! every profile's sessions with the agent's own conversation id
//! (`claude_session_id`, `codex_session_id`) and transcript path. Some
//! versions leave the status out of that listing; then each profile's
//! `agent-deck -p <profile> status --json -verbose` gives it. Each row is
//! matched to a conversation the import scan found (by that id, else by
//! transcript path). A manager that isn't installed, fails or prints
//! something unreadable is quietly left out.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::Value;

use crate::agents::Agent;
use crate::import::Candidate;

/// A session manager rlord can read from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Source {
    AgentDeck,
}

impl Source {
    pub const ALL: &'static [Source] = &[Source::AgentDeck];

    /// Its key in results (`source`).
    pub fn key(self) -> &'static str {
        match self {
            Source::AgentDeck => "agent-deck",
        }
    }

    /// The source a `key` names.
    pub fn from_key(key: &str) -> Option<Source> {
        Source::ALL.iter().copied().find(|s| s.key() == key)
    }

    /// What to call it when talking to the user.
    pub fn label(self) -> &'static str {
        match self {
            Source::AgentDeck => "Agent Deck",
        }
    }

    /// Its command.
    pub fn bin(self) -> &'static str {
        match self {
            Source::AgentDeck => "agent-deck",
        }
    }

    /// The read-only listing: every profile's sessions, as JSON.
    fn list_args(self) -> Vec<String> {
        match self {
            Source::AgentDeck => ["list", "--json", "-all"].map(String::from).to_vec(),
        }
    }

    /// The read-only status summary of one profile, as JSON.
    fn status_args(self, profile: &str) -> Vec<String> {
        match self {
            Source::AgentDeck => ["-p", profile, "status", "--json", "-verbose"]
                .map(String::from)
                .to_vec(),
        }
    }

    /// Its sessions from what `list_args` printed. None: unreadable.
    pub fn parse(self, out: &str) -> Option<Vec<External>> {
        match self {
            Source::AgentDeck => parse_agent_deck(out),
        }
    }
}

/// One session in another manager.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct External {
    /// `Source::key`.
    pub source: &'static str,
    /// The manager's own id for it.
    pub id: String,
    /// Its name there.
    pub title: Option<String>,
    pub path: Option<String>,
    /// A hint only, never applied by itself: its group there as rlord tags,
    /// one per level (`group_tags`).
    pub tag_hint: Vec<String>,
    /// Its group there, as the manager writes it.
    pub source_group: Option<String>,
    /// The agent it runs there (claude, codex, gemini, shell…).
    pub tool: String,
    /// The agent's own conversation id, when the manager knows it (or its
    /// transcript's file name gives it).
    pub conversation: Option<String>,
    pub transcript: Option<String>,
    pub archived: bool,
    /// Running there now (its status says so, or a terminal is attached),
    /// or None when the manager didn't say: then it may be. Resuming it in
    /// rlord at the same time would fork the conversation.
    pub running: Option<bool>,
    pub status: Option<String>,
    /// Its latest activity there (ms epoch), when the manager says.
    pub last_activity_ms: Option<i64>,
    /// Its profile there (Agent Deck), as the listing gave it.
    pub profile: Option<String>,
    /// The machine it runs on, when not this one (Agent Deck's `ssh_host`):
    /// its conversation isn't on this machine to import.
    pub host: Option<String>,
    /// The command that stops it there (for the user to run; rlord never
    /// runs it).
    pub stop_command: String,
    /// `stop_command` when it runs there or may (`maybe_running`): the one
    /// place that rule is applied. Callers show this.
    pub stop_first: Option<String>,
}

impl External {
    /// It runs there, or may (not archived, and the manager didn't say).
    pub fn maybe_running(&self) -> bool {
        self.running == Some(true) || (self.running.is_none() && !self.archived)
    }

    fn set_stop_first(&mut self) {
        self.stop_first = self.maybe_running().then(|| self.stop_command.clone());
    }
}

/// Agent Deck's statuses for a session whose agent is (or is about to be)
/// running: `stopped` and `error` are the rest.
const AGENT_DECK_LIVE: &[&str] = &["running", "waiting", "idle", "starting", "queued"];

/// Agent Deck's catch-all group (`DefaultGroupPath`): no group of its own.
const AGENT_DECK_DEFAULT_GROUP: &str = "my-sessions";

/// The first JSON value of type `T` in `out` that starts a line: a notice
/// printed before it, or text after it, doesn't hide it.
fn first_json<T: serde::de::DeserializeOwned>(out: &str, open: char) -> Option<T> {
    let mut at = 0;
    for line in out.split_inclusive('\n') {
        if line.trim_start().starts_with(open) {
            let mut it = serde_json::Deserializer::from_str(&out[at..]).into_iter::<T>();
            if let Some(Ok(v)) = it.next() {
                return Some(v);
            }
        }
        at += line.len();
    }
    None
}

fn text(v: &Value, k: &str) -> Option<String> {
    v[k].as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// The conversation id a transcript's file name carries: Claude's
/// `<uuid>.jsonl`, Codex's `rollout-<time>-<uuid>.jsonl`.
fn conversation_of(transcript: &str) -> Option<String> {
    let stem = Path::new(transcript).file_stem()?.to_str()?;
    let id = stem.get(stem.len().checked_sub(36)?..)?;
    uuid::Uuid::parse_str(id).ok().map(|_| id.to_string())
}

/// `agent-deck list --json` rows. Every field but `id` is optional: older
/// versions leave some out (`status`, `archived`, `viewers` among them).
pub fn parse_agent_deck(out: &str) -> Option<Vec<External>> {
    let rows: Vec<Value> = first_json(out, '[')?;
    Some(
        rows.iter()
            .filter_map(|r| {
                let id = text(r, "id")?;
                let tool = text(r, "tool").unwrap_or_default();
                let status = text(r, "status");
                let viewers = r["viewers"].as_array().is_some_and(|a| !a.is_empty());
                let running = match &status {
                    _ if viewers => Some(true),
                    Some(s) => Some(AGENT_DECK_LIVE.contains(&s.as_str())),
                    // No status: a tmux session it names runs; else unknown.
                    None => text(r, "tmux_session").map(|_| true),
                };
                let transcript = text(r, "transcript_path");
                let conversation = text(r, "claude_session_id")
                    .filter(|_| tool != "codex")
                    .or_else(|| text(r, "codex_session_id"))
                    .or_else(|| transcript.as_deref().and_then(conversation_of));
                let profile = text(r, "profile");
                let source_group = text(r, "group");
                let mut e = External {
                    source: Source::AgentDeck.key(),
                    title: text(r, "title"),
                    path: text(r, "path"),
                    tag_hint: source_group.as_deref().map(group_tags).unwrap_or_default(),
                    source_group,
                    tool,
                    conversation,
                    transcript,
                    archived: r["archived"].as_bool().unwrap_or(false),
                    running,
                    status,
                    last_activity_ms: text(r, "last_activity_at")
                        .as_deref()
                        .and_then(parse_rfc3339),
                    stop_command: stop_command(profile.as_deref(), &id),
                    profile,
                    host: text(r, "ssh_host"),
                    stop_first: None,
                    id,
                };
                e.set_stop_first();
                Some(e)
            })
            .collect(),
    )
}

/// `2026-11-09T16:32:34-08:00` (or `Z`, fractional seconds) as ms epoch.
pub fn parse_rfc3339(t: &str) -> Option<i64> {
    let b = t.as_bytes();
    let num = |r: std::ops::Range<usize>| t.get(r)?.parse::<i64>().ok();
    if b.len() < 20 || b[4] != b'-' || b[7] != b'-' || !matches!(b[10], b'T' | b' ') {
        return None;
    }
    let (y, mo, d) = (num(0..4)?, num(5..7)?, num(8..10)?);
    let (h, mi, sec) = (num(11..13)?, num(14..16)?, num(17..19)?);
    let mut i = 19;
    let mut ms = 0;
    if b.get(i) == Some(&b'.') {
        let start = i + 1;
        i = start;
        while b.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
        let frac = t.get(start..i.min(start + 3))?;
        ms = format!("{frac:0<3}").parse::<i64>().ok()?;
    }
    let offset_min = match b.get(i)? {
        b'Z' | b'z' => 0,
        sign @ (b'+' | b'-') => {
            let m = num(i + 1..i + 3)? * 60 + num(i + 4..i + 6)?;
            if *sign == b'-' {
                -m
            } else {
                m
            }
        }
        _ => return None,
    };
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) {
        return None;
    }
    // Days from the civil date (Howard Hinnant's algorithm).
    let y = if mo <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (mo + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(((days * 24 + h) * 60 + mi - offset_min) * 60_000 + sec * 1000 + ms)
}

fn stop_command(profile: Option<&str>, id: &str) -> String {
    match profile {
        Some(p) => format!("agent-deck -p {p} session stop {id}"),
        None => format!("agent-deck session stop {id}"),
    }
}

/// Session id to status from `agent-deck status --json -verbose`.
pub fn parse_agent_deck_status(out: &str) -> Option<HashMap<String, String>> {
    let v: Value = first_json(out, '{')?;
    Some(
        v["sessions"]
            .as_array()?
            .iter()
            .filter_map(|s| Some((text(s, "id")?, text(s, "status")?)))
            .collect(),
    )
}

/// Words as rlord writes a name or tag: lowercase, dashes between words.
pub fn slug(s: &str) -> String {
    let mut out = String::new();
    for ch in s.trim().chars().flat_map(char::to_lowercase) {
        if ch.is_alphanumeric() {
            out.push(ch);
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
    }
    out.trim_end_matches('-').to_string()
}

/// A manager's group path (`work/API Team`) as rlord's groups: one tag per
/// level (`work`, `api-team`), each lowercase with dashes. Agent Deck's
/// catch-all `my-sessions` at the top gives none.
pub fn group_tags(path: &str) -> Vec<String> {
    let mut tags: Vec<String> = Vec::new();
    for (i, seg) in path
        .split('/')
        .map(slug)
        .filter(|s| !s.is_empty())
        .enumerate()
    {
        if (i == 0 && seg == AGENT_DECK_DEFAULT_GROUP) || tags.contains(&seg) {
            continue;
        }
        tags.push(seg);
    }
    tags
}

/// One manager's sessions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listing {
    pub source: Source,
    pub rows: Vec<External>,
}

/// What running one of a manager's commands gave.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ran {
    /// The manager isn't installed.
    Absent,
    /// Installed, but the command failed or took too long.
    Failed,
    Printed(String),
}

impl From<Option<String>> for Ran {
    fn from(o: Option<String>) -> Ran {
        o.map_or(Ran::Absent, Ran::Printed)
    }
}

/// Runs one of a manager's read-only commands (its arguments).
/// Injectable so tests never run one.
pub type Lister<'a> = &'a (dyn Fn(Source, &[String]) -> Ran + Sync);

/// The installed managers' sessions.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Found {
    pub listings: Vec<Listing>,
    /// Installed, but its listing failed or couldn't be read: a
    /// conversation may still run there.
    pub unreadable: Vec<Source>,
}

/// Every installed manager's sessions, through `run`. An absent one is
/// left out quietly; one whose listing fails or is unreadable is in
/// `unreadable`. Rows the listing gave no running state get it from each
/// profile's status (asked at once), when that answers; else it stays
/// unknown.
pub fn list(run: Lister) -> Found {
    let mut f = Found::default();
    for &s in Source::ALL {
        let rows = match run(s, &s.list_args()) {
            Ran::Absent => continue,
            Ran::Failed => None,
            Ran::Printed(out) => s.parse(&out),
        };
        match rows {
            Some(mut rows) => {
                fill_running(s, &mut rows, run);
                f.listings.push(Listing { source: s, rows });
            }
            None => f.unreadable.push(s),
        }
    }
    f
}

fn fill_running(s: Source, rows: &mut [External], run: Lister) {
    let profiles: BTreeSet<String> = rows
        .iter()
        .filter(|r| r.running.is_none())
        .map(|r| r.profile.clone().unwrap_or_else(|| "default".into()))
        .collect();
    let statuses: Vec<(String, HashMap<String, String>)> = std::thread::scope(|sc| {
        let asks: Vec<_> = profiles
            .into_iter()
            .map(|p| {
                sc.spawn(move || match run(s, &s.status_args(&p)) {
                    Ran::Printed(o) => parse_agent_deck_status(&o).map(|m| (p, m)),
                    _ => None,
                })
            })
            .collect();
        asks.into_iter()
            .filter_map(|h| h.join().ok().flatten())
            .collect()
    });
    for (p, status) in statuses {
        for r in rows
            .iter_mut()
            .filter(|r| r.running.is_none() && r.profile.as_deref().unwrap_or("default") == p)
        {
            if let Some(st) = status.get(&r.id) {
                r.running = Some(AGENT_DECK_LIVE.contains(&st.as_str()));
                r.status = Some(st.clone());
                r.set_stop_first();
            }
        }
    }
}

/// How long one of a manager's commands may take.
const LIMIT: Duration = Duration::from_secs(8);

/// How long an answer is reused: one import of several conversations runs
/// each command once, not once each.
const REUSE: Duration = Duration::from_secs(20);

type Cache = HashMap<(Source, Vec<String>), (Instant, String)>;
static CACHE: std::sync::LazyLock<Mutex<Cache>> = std::sync::LazyLock::new(Default::default);

/// The real `Lister`: the manager's own command, found on PATH or through
/// the login shell, at most `LIMIT`. What it printed is reused for
/// `REUSE`; a failure isn't (the next call tries again). May start the
/// login shell: never call it holding a lock others wait on.
pub fn run_listing(s: Source, args: &[String]) -> Ran {
    let key = (s, args.to_vec());
    if let Ok(c) = CACHE.lock() {
        if let Some((_, out)) = c.get(&key).filter(|(at, _)| at.elapsed() < REUSE) {
            return Ran::Printed(out.clone());
        }
    }
    let Some(bin) = crate::agents::install::resolve(s.bin()) else {
        return Ran::Absent;
    };
    let Some(out) = run_bin(&bin, args) else {
        return Ran::Failed;
    };
    if let Ok(mut c) = CACHE.lock() {
        c.insert(key, (Instant::now(), out.clone()));
    }
    Ran::Printed(out)
}

fn run_bin(bin: &Path, args: &[String]) -> Option<String> {
    let mut cmd = Command::new(bin);
    // Not as if from inside a tmux pane (rlord's or the user's).
    crate::agents::scrub_pane_env(cmd.args(args))
        .env_remove("TMUX")
        .env_remove("TMUX_PANE")
        .stderr(Stdio::null());
    let (st, out) = crate::process::run_to_file(cmd, &std::env::temp_dir(), LIMIT, None).ok()?;
    st.success().then_some(out)
}

/// Why a manager's session isn't among the scan's conversations.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Unmatched {
    pub source: &'static str,
    pub id: String,
    pub title: Option<String>,
    pub path: Option<String>,
    pub source_group: Option<String>,
    pub tool: String,
    /// The agent's conversation id, when known: scan it by id to see it.
    pub conversation: Option<String>,
    pub running: Option<bool>,
    pub reason: String,
}

/// The scan's conversations matched to the managers' sessions.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Matches {
    /// Per candidate (same order): its session in a manager, if any.
    pub by_candidate: Vec<Option<External>>,
    /// Live (not archived) sessions in a manager that match none of them.
    pub unmatched: Vec<Unmatched>,
    /// Live sessions whose conversation rlord already has: not listed.
    pub already_in_rlord: usize,
}

/// Match each candidate to a manager's session: by the agent's
/// conversation id, else by transcript path (as written, or both resolved
/// to the same file). Several sessions on one conversation (a fork, a
/// recovered row): a live one first, then a running one. Sessions matching
/// no candidate: archived ones and those `keep` turns down (the scan's own
/// narrowing) are left out; the rest are counted when `tracked` (rlord
/// already has the conversation), else listed with why.
pub fn match_rows(
    cands: &[Candidate],
    listings: &[Listing],
    tracked: &dyn Fn(&str) -> bool,
    keep: &dyn Fn(&External) -> bool,
) -> Matches {
    let mut out = Matches {
        by_candidate: vec![None; cands.len()],
        ..Default::default()
    };
    if listings.is_empty() {
        return out;
    }
    let canon = |p: &str| std::fs::canonicalize(p).ok();
    let by_id: HashMap<&str, usize> = cands
        .iter()
        .enumerate()
        .map(|(i, c)| (c.agent_session.as_str(), i))
        .collect();
    let by_path: HashMap<&Path, usize> = cands
        .iter()
        .enumerate()
        .map(|(i, c)| (Path::new(&c.transcript), i))
        .collect();
    // Resolved paths: only once a row misses by id and by path as written.
    let mut by_canon: Option<HashMap<PathBuf, usize>> = None;
    let rank = |e: &External| (!e.archived, e.running == Some(true));
    for l in listings {
        for row in &l.rows {
            let mut hit = row
                .conversation
                .as_deref()
                .and_then(|id| by_id.get(id))
                .or_else(|| by_path.get(Path::new(row.transcript.as_deref()?)))
                .copied();
            if hit.is_none() {
                if let Some(real) = row.transcript.as_deref().and_then(canon) {
                    let m = by_canon.get_or_insert_with(|| {
                        cands
                            .iter()
                            .enumerate()
                            .filter_map(|(i, c)| Some((canon(&c.transcript)?, i)))
                            .collect()
                    });
                    hit = m.get(&real).copied();
                }
            }
            if let Some(i) = hit {
                let slot = &mut out.by_candidate[i];
                if slot.as_ref().is_none_or(|e| rank(row) > rank(e)) {
                    *slot = Some(row.clone());
                }
                continue;
            }
            if row.archived || !keep(row) {
                continue;
            }
            if row.conversation.as_deref().is_some_and(tracked) {
                out.already_in_rlord += 1;
                continue;
            }
            out.unmatched.push(Unmatched {
                source: row.source,
                id: row.id.clone(),
                title: row.title.clone(),
                path: row.path.clone(),
                source_group: row.source_group.clone(),
                tool: row.tool.clone(),
                conversation: row.conversation.clone(),
                running: row.running,
                reason: unmatched_reason(l.source, row),
            });
        }
    }
    out
}

fn unmatched_reason(s: Source, row: &External) -> String {
    if let Some(h) = &row.host {
        return format!("runs on {h}; only this machine's conversations can be imported");
    }
    match Agent::parse(&row.tool) {
        Some(a) if !a.importable() => {
            format!(
                "runs {}; rlord can't import its conversations yet",
                a.label()
            )
        }
        None => format!(
            "runs '{}' in {}; rlord imports only Claude Code and Codex conversations",
            row.tool,
            s.label()
        ),
        Some(_) if row.conversation.is_none() && row.transcript.is_none() => format!(
            "{} doesn't know its conversation id yet (it may never have started)",
            s.label()
        ),
        Some(_) => "not among the scanned conversations: older than the window, past the \
                    limit, or its transcript is gone; scan its conversation id to check"
            .to_string(),
    }
}

/// One group in a manager's setup.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GroupStat {
    /// As the manager writes it (`work/api`).
    pub path: String,
    /// Levels: `work` is 1, `work/api` 2.
    pub depth: usize,
    /// Live (not archived) sessions directly in it.
    pub sessions: usize,
    pub archived: usize,
    /// Live ones with no activity in `Setup::stale_days`.
    pub stale: usize,
}

/// A manager's whole setup in numbers, so the overlord can judge it
/// cheaply: how big, how nested, how much is stale or duplicated.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Setup {
    pub source: &'static str,
    pub label: &'static str,
    /// Every session listed, archived ones too.
    pub sessions: usize,
    pub archived: usize,
    /// Live sessions running there now, and those it didn't say about.
    pub running: usize,
    pub running_unknown: usize,
    /// Live sessions per agent (claude, codex, gemini, shell…).
    pub tools: BTreeMap<String, usize>,
    pub stale_days: i64,
    /// Live, not running, no activity in `stale_days`.
    pub stale: usize,
    /// Live sessions whose last activity isn't known.
    pub activity_unknown: usize,
    /// The deepest group path's levels.
    pub max_depth: usize,
    /// The group tree (parents included), by path; at most `GROUPS_MAX`.
    pub groups: Vec<GroupStat>,
    pub groups_more: usize,
    /// Live sessions in no group (or the catch-all one).
    pub ungrouped: usize,
    /// Live sessions whose titles are the same or nearly (`auth-fix`,
    /// `Auth fix 2`, `auth-fix-copy`): titles per set, at most
    /// `DUPLICATES_MAX` sets.
    pub duplicates: Vec<Vec<String>>,
}

const GROUPS_MAX: usize = 40;
const DUPLICATES_MAX: usize = 20;

/// What makes titles near-duplicates: the same words once numbering and
/// copy/fork/new/old suffixes are dropped.
fn near_key(title: &str) -> String {
    let mut words: Vec<String> = slug(title).split('-').map(str::to_string).collect();
    while words.len() > 1
        && words.last().is_some_and(|w| {
            w.chars().all(|c| c.is_ascii_digit())
                || ["copy", "fork", "new", "old", "again", "bis"].contains(&w.as_str())
                || (w.starts_with('v') && w.len() > 1 && w[1..].chars().all(|c| c.is_ascii_digit()))
        })
    {
        words.pop();
    }
    words.join("-")
}

/// The setup summary of one manager. `activity`: a session's latest
/// activity (ms epoch), from its conversation when the scan found it, else
/// what the manager says. `now`: ms epoch.
pub fn setup_summary(
    l: &Listing,
    activity: &dyn Fn(&External) -> Option<i64>,
    now: i64,
    stale_days: i64,
) -> Setup {
    let stale_before = now - stale_days * 24 * 3_600_000;
    let mut tree: BTreeMap<String, GroupStat> = BTreeMap::new();
    let mut s = Setup {
        source: l.source.key(),
        label: l.source.label(),
        sessions: l.rows.len(),
        archived: 0,
        running: 0,
        running_unknown: 0,
        tools: BTreeMap::new(),
        stale_days,
        stale: 0,
        activity_unknown: 0,
        max_depth: 0,
        groups: Vec::new(),
        groups_more: 0,
        ungrouped: 0,
        duplicates: Vec::new(),
    };
    let mut near: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for r in &l.rows {
        let levels: Vec<&str> = r
            .source_group
            .as_deref()
            .unwrap_or("")
            .split('/')
            .map(str::trim)
            .filter(|x| !x.is_empty())
            .collect();
        let path = levels.join("/");
        for d in 1..=levels.len() {
            let p = levels[..d].join("/");
            tree.entry(p.clone()).or_insert(GroupStat {
                path: p,
                depth: d,
                sessions: 0,
                archived: 0,
                stale: 0,
            });
        }
        s.max_depth = s.max_depth.max(levels.len());
        if r.archived {
            s.archived += 1;
            if let Some(g) = tree.get_mut(&path) {
                g.archived += 1;
            }
            continue;
        }
        *s.tools.entry(r.tool.clone()).or_default() += 1;
        match r.running {
            Some(true) => s.running += 1,
            None => s.running_unknown += 1,
            Some(false) => {}
        }
        let stale = match activity(r) {
            Some(t) => r.running != Some(true) && t < stale_before,
            None => {
                s.activity_unknown += 1;
                false
            }
        };
        s.stale += usize::from(stale);
        match tree.get_mut(&path) {
            Some(g) if path != AGENT_DECK_DEFAULT_GROUP => {
                g.sessions += 1;
                g.stale += usize::from(stale);
            }
            g => {
                s.ungrouped += 1;
                if let Some(g) = g {
                    g.sessions += 1;
                    g.stale += usize::from(stale);
                }
            }
        }
        if let Some(t) = &r.title {
            near.entry(near_key(t)).or_default().push(t.clone());
        }
    }
    s.groups = tree.into_values().collect();
    s.groups_more = s.groups.len().saturating_sub(GROUPS_MAX);
    s.groups.truncate(GROUPS_MAX);
    s.duplicates = near
        .into_values()
        .filter(|t| t.len() > 1)
        .take(DUPLICATES_MAX)
        .map(|mut t| {
            t.truncate(5);
            t
        })
        .collect();
    s
}

/// The manager's session on candidate `c`'s conversation, if any: for the
/// import itself, which looks again.
pub fn find(listings: &[Listing], c: &Candidate) -> Option<External> {
    match_rows(std::slice::from_ref(c), listings, &|_| false, &|_| true)
        .by_candidate
        .pop()
        .flatten()
}

/// What to tell the user about importing a conversation that runs in
/// another manager now, or may (the manager didn't say). None when it
/// doesn't.
pub fn running_warning(e: &External) -> Option<String> {
    let label = Source::from_key(e.source).map_or(e.source, |s| s.label());
    match e.running {
        Some(true) => Some(format!(
            "still running in {label}{}: stop it there first (`{}`), then resume it here; \
             running in both forks the conversation",
            e.title
                .as_deref()
                .map(|t| format!(" as '{t}'"))
                .unwrap_or_default(),
            e.stop_command
        )),
        _ => e
            .stop_first
            .as_ref()
            .map(|c| format!("if it's running in {label}, stop it there first: {c}")),
    }
}

/// What to tell the user when a manager is installed but couldn't be read:
/// the conversation may run there.
pub fn unreadable_warning(s: Source) -> String {
    format!(
        "{} couldn't be read: if this conversation runs there, stop it there first",
        s.label()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "11111111-1111-4111-8111-111111111111";
    const B: &str = "22222222-2222-4222-8222-222222222222";
    const C: &str = "33333333-3333-4333-8333-333333333333";
    const E: &str = "55555555-5555-4555-8555-555555555555";

    /// Made-up `agent-deck list --json -all` output, in its shape.
    const FIXTURE: &str = r#"[
      {"id": "ad-1", "title": "auth-fix", "path": "/work/app", "group": "work/API Team",
       "tool": "claude", "account": "", "command": "claude", "status": "waiting",
       "status_source": "live", "tmux_session": "agentdeck_auth-fix_1", "profile": "default",
       "created_at": "2026-11-09T16:32:34-08:00", "archived": false,
       "claude_session_id": "11111111-1111-4111-8111-111111111111",
       "transcript_path": "/home/u/.claude/projects/-work-app/11111111-1111-4111-8111-111111111111.jsonl",
       "last_activity_at": "2026-11-10T09:00:00-08:00", "viewers": []},
      {"id": "ad-2", "title": "old-spike", "path": "/work/app", "group": "my-sessions",
       "tool": "claude", "status": "stopped", "profile": "side", "archived": true,
       "transcript_path": "/home/u/.claude/projects/-work-app/22222222-2222-4222-8222-222222222222.jsonl"},
      {"id": "ad-3", "title": "gem", "path": "/work/x", "group": "misc", "tool": "gemini",
       "status": "idle", "profile": "default", "archived": false},
      {"id": "ad-4", "title": "cx", "path": "/work/y", "group": "", "tool": "codex",
       "status": "stopped", "profile": "default", "archived": false,
       "codex_session_id": "33333333-3333-4333-8333-333333333333",
       "viewers": [{"name": "/dev/ttys001", "tty": "/dev/ttys001"}]},
      {"id": "ad-5", "title": "fresh", "path": "/work/z", "tool": "claude",
       "status": "stopped", "profile": "default", "archived": false},
      {"id": "ad-6", "title": "far", "path": "/srv/q", "tool": "claude", "status": "stopped",
       "ssh_host": "devbox", "claude_session_id": "55555555-5555-4555-8555-555555555555"},
      {"title": "no id"}
    ]"#;

    /// The same kind of listing from a version that leaves out status,
    /// archived, viewers and tmux_session (v1.16.38 does).
    const BARE: &str = r#"[
      {"id": "b-1", "title": "one", "path": "/w/1", "group": "my-sessions", "tool": "claude",
       "account": "", "command": "claude", "profile": "default",
       "created_at": "2026-11-09T16:32:34-08:00",
       "claude_session_id": "11111111-1111-4111-8111-111111111111",
       "transcript_path": "/t/11111111-1111-4111-8111-111111111111.jsonl"},
      {"id": "b-2", "title": "two", "path": "/w/2", "group": "work", "tool": "claude",
       "profile": "default", "claude_session_id": "22222222-2222-4222-8222-222222222222"},
      {"id": "b-3", "title": "three", "path": "/w/3", "group": "work", "tool": "claude",
       "profile": "side", "claude_session_id": "33333333-3333-4333-8333-333333333333"}
    ]"#;

    /// Made-up `agent-deck -p default status --json -verbose` output.
    const STATUS_DEFAULT: &str = r#"{"total": 2, "idle": 1, "stopped": 1, "sessions": [
      {"id": "b-1", "title": "one", "path": "/w/1", "status": "idle", "tool": "claude"},
      {"id": "b-2", "title": "two", "path": "/w/2", "status": "stopped", "tool": "claude"}]}"#;

    fn cand(id: &str, transcript: &str) -> Candidate {
        Candidate {
            agent: "claude".into(),
            agent_session: id.into(),
            transcript: transcript.into(),
            cwd: "/work/app".into(),
            dir_exists: true,
            repo: None,
            branch: None,
            worktree: false,
            recreatable: false,
            title: None,
            first_prompt: None,
            last_prompt: None,
            last_reply: None,
            pr_url: None,
            entrypoint: None,
            started_at: None,
            last_active_at: 1,
            last_user_at: None,
            last_agent_at: None,
            open_elsewhere: false,
            maybe_held_by_codex_server: false,
            recently_written: false,
        }
    }

    fn listings() -> Vec<Listing> {
        list(&|_, args| (args[0] == "list").then(|| FIXTURE.to_string()).into()).listings
    }

    fn all(_: &External) -> bool {
        true
    }

    #[test]
    fn parses_agent_deck_rows() {
        let rows = parse_agent_deck(FIXTURE).unwrap();
        // The row without an id is dropped.
        assert_eq!(rows.len(), 6);
        let r = &rows[0];
        assert_eq!(r.source, "agent-deck");
        assert_eq!(Source::from_key(r.source), Some(Source::AgentDeck));
        assert_eq!(Source::from_key("nope"), None);
        assert_eq!(r.title.as_deref(), Some("auth-fix"));
        assert_eq!(r.conversation.as_deref(), Some(A));
        assert_eq!(r.tag_hint, ["work", "api-team"]);
        assert_eq!(r.source_group.as_deref(), Some("work/API Team"));
        assert!(!r.archived);
        // The profile is always named, the default one too.
        assert_eq!(r.stop_command, "agent-deck -p default session stop ad-1");
        // Running there: stop first.
        assert_eq!(r.stop_first.as_deref(), Some(r.stop_command.as_str()));
        // Another profile: the stop command names it. No session id: the
        // transcript's file name gives it.
        assert_eq!(rows[1].stop_command, "agent-deck -p side session stop ad-2");
        assert_eq!(rows[1].stop_first, None);
        // No profile in the listing: none in the command.
        let np = parse_agent_deck(r#"[{"id": "n1", "tool": "claude"}]"#).unwrap();
        assert_eq!(np[0].stop_command, "agent-deck session stop n1");
        // Not known whether it runs, and not archived: stop first too.
        assert_eq!(
            np[0].stop_first.as_deref(),
            Some("agent-deck session stop n1")
        );
        assert!(rows[1].archived);
        assert_eq!(rows[1].conversation.as_deref(), Some(B));
        // Codex: its own id field.
        assert_eq!(rows[3].conversation.as_deref(), Some(C));
        assert!(parse_agent_deck("not json").is_none());
        assert!(parse_agent_deck("[{").is_none());
    }

    #[test]
    fn text_around_the_listing_doesnt_hide_it() {
        // A notice line that itself starts with `[`, and a tip after.
        let out = format!("[notice] update available [v9]\n{FIXTURE}\nTip: try `agent-deck`\n");
        assert_eq!(parse_agent_deck(&out).unwrap().len(), 6);
        let st = format!("Status:\n{STATUS_DEFAULT}\n(2 sessions)");
        assert_eq!(parse_agent_deck_status(&st).unwrap()["b-1"], "idle");
    }

    #[test]
    fn running_there_comes_from_status_viewers_or_tmux() {
        let rows = parse_agent_deck(FIXTURE).unwrap();
        // waiting: running; stopped: not; stopped but someone attached: running.
        assert_eq!(rows[0].running, Some(true));
        assert_eq!(rows[1].running, Some(false));
        assert_eq!(rows[2].running, Some(true));
        assert_eq!(rows[3].running, Some(true));
        assert_eq!(rows[4].running, Some(false));
        // No status: a tmux session says it runs; nothing says: unknown.
        let old = parse_agent_deck(
            r#"[{"id": "o1", "tool": "claude", "tmux_session": "agentdeck_x"},
                {"id": "o2", "tool": "claude"}]"#,
        )
        .unwrap();
        assert_eq!((old[0].running, old[1].running), (Some(true), None));
        let w = running_warning(&rows[0]).unwrap();
        assert!(w.contains("Agent Deck as 'auth-fix'"), "{w}");
        assert!(
            w.contains("`agent-deck -p default session stop ad-1`"),
            "{w}"
        );
        assert!(running_warning(&rows[4]).is_none());
    }

    #[test]
    fn a_listing_without_status_asks_each_profiles_status() {
        let asked = std::sync::Mutex::new(Vec::new());
        let run = |_: Source, args: &[String]| {
            asked.lock().unwrap().push(args.join(" "));
            match args {
                [l, ..] if l == "list" => Ran::Printed(BARE.to_string()),
                [_, p, ..] if p == "default" => Ran::Printed(STATUS_DEFAULT.to_string()),
                // The other profile's status fails.
                _ => Ran::Failed,
            }
        };
        let rows = &list(&run).listings[0].rows;
        assert_eq!(rows[0].running, Some(true));
        assert_eq!(rows[0].status.as_deref(), Some("idle"));
        assert_eq!(rows[1].running, Some(false));
        // Filled in from the status: the stop-first rule follows it.
        assert_eq!(rows[1].stop_first, None);
        // Not known: it may be running, so the import says to stop it first.
        assert_eq!(rows[2].running, None);
        assert!(rows[2].maybe_running() && !rows[1].maybe_running());
        let w = running_warning(&rows[2]).unwrap();
        assert_eq!(
            w,
            "if it's running in Agent Deck, stop it there first: \
             agent-deck -p side session stop b-3"
        );
        let mut asked = asked.into_inner().unwrap();
        asked.sort();
        assert_eq!(
            asked,
            [
                "-p default status --json -verbose",
                "-p side status --json -verbose",
                "list --json -all"
            ]
        );
        // With every status failing, every row stays unknown.
        let rows = &list(&|_, a: &[String]| (a[0] == "list").then(|| BARE.to_string()).into())
            .listings[0]
            .rows;
        assert!(rows
            .iter()
            .all(|r| r.running.is_none() && r.maybe_running()));
    }

    #[test]
    fn maps_groups_to_one_tag_per_level() {
        assert_eq!(group_tags("work/API Team"), ["work", "api-team"]);
        assert_eq!(group_tags("clients/acme_corp"), ["clients", "acme-corp"]);
        assert_eq!(group_tags("  Infra  "), ["infra"]);
        assert_eq!(group_tags("a//b/"), ["a", "b"]);
        assert_eq!(group_tags("ops & tools"), ["ops-tools"]);
        assert_eq!(group_tags("x/x"), ["x"]);
        // Agent Deck's catch-all, and nothing at all: no group.
        assert!(group_tags("my-sessions").is_empty());
        assert_eq!(group_tags("my-sessions/side"), ["side"]);
        assert!(group_tags("").is_empty());
        assert!(group_tags("/ /").is_empty());
        assert_eq!(slug(" Auth Fix: v2! "), "auth-fix-v2");
    }

    #[test]
    fn matches_by_conversation_id_and_by_transcript_path() {
        let cands = [
            // Matched by claude_session_id (its transcript path differs).
            cand(A, "/elsewhere/a.jsonl"),
            // ad-2 has no session id: matched by its transcript.
            cand(B, &format!("/home/u/.claude/projects/-work-app/{B}.jsonl")),
            // In no manager.
            cand("44444444-4444-4444-8444-444444444444", "/x.jsonl"),
        ];
        let m = match_rows(&cands, &listings(), &|_| false, &all);
        assert_eq!(m.by_candidate[0].as_ref().unwrap().id, "ad-1");
        assert_eq!(m.by_candidate[1].as_ref().unwrap().id, "ad-2");
        assert!(m.by_candidate[2].is_none());
        assert_eq!(find(&listings(), &cands[0]).unwrap().id, "ad-1");
        assert!(find(&listings(), &cands[2]).is_none());
        // A transcript path alone (its name carries no id).
        let l = vec![Listing {
            source: Source::AgentDeck,
            rows: parse_agent_deck(
                r#"[{"id": "p-1", "tool": "claude", "transcript_path": "/t/named.jsonl"}]"#,
            )
            .unwrap(),
        }];
        assert_eq!(find(&l, &cand(A, "/t/named.jsonl")).unwrap().id, "p-1");
    }

    #[test]
    fn matches_a_transcript_path_through_a_symlink() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real");
        std::fs::create_dir(&real).unwrap();
        let file = real.join("t.jsonl");
        std::fs::write(&file, "").unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        // The scan saw it through the link; the manager names the real path.
        let c = cand(B, &link.join("t.jsonl").to_string_lossy());
        let l = vec![Listing {
            source: Source::AgentDeck,
            rows: parse_agent_deck(&format!(
                r#"[{{"id": "ad-9", "tool": "claude", "transcript_path": "{}"}}]"#,
                file.display()
            ))
            .unwrap(),
        }];
        assert_eq!(find(&l, &c).unwrap().id, "ad-9");
    }

    #[test]
    fn a_live_session_wins_over_an_archived_one_on_the_same_conversation() {
        let json = format!(
            r#"[{{"id": "old", "tool": "claude", "archived": true, "claude_session_id": "{A}"}},
               {{"id": "new", "tool": "claude", "archived": false, "claude_session_id": "{A}"}},
               {{"id": "older", "tool": "claude", "archived": true, "claude_session_id": "{A}"}}]"#
        );
        let l = vec![Listing {
            source: Source::AgentDeck,
            rows: parse_agent_deck(&json).unwrap(),
        }];
        let m = match_rows(&[cand(A, "/a.jsonl")], &l, &|_| false, &all);
        assert_eq!(m.by_candidate[0].as_ref().unwrap().id, "new");
    }

    #[test]
    fn unmatched_rows_say_why() {
        // Nothing scanned: every live row is unmatched; archived ones aren't
        // listed; one rlord already tracks is only counted.
        let m = match_rows(&[], &listings(), &|id| id == C, &all);
        let why: Vec<(&str, &str)> = m
            .unmatched
            .iter()
            .map(|u| (u.id.as_str(), u.reason.as_str()))
            .collect();
        assert_eq!(m.already_in_rlord, 1);
        assert_eq!(why.len(), 4, "{why:?}");
        assert_eq!(why[0].0, "ad-1");
        assert!(why[0].1.contains("scan its conversation id"), "{why:?}");
        assert_eq!(why[1].0, "ad-3");
        assert!(why[1].1.contains("'gemini'"), "{why:?}");
        assert_eq!(why[2].0, "ad-5");
        assert!(
            why[2].1.contains("doesn't know its conversation id"),
            "{why:?}"
        );
        assert_eq!(why[3].0, "ad-6");
        assert!(why[3].1.contains("runs on devbox"), "{why:?}");
        let u = &m.unmatched[0];
        assert_eq!(u.conversation.as_deref(), Some(A));
        assert_eq!(u.path.as_deref(), Some("/work/app"));
        assert_eq!(u.source_group.as_deref(), Some("work/API Team"));
        assert_eq!(m.unmatched[1].running, Some(true));
    }

    #[test]
    fn already_in_rlord_follows_the_narrowing_and_skips_archived_rows() {
        // A row known only by its transcript, whose conversation rlord has:
        // counted, not listed with a wrong reason.
        let json = format!(
            r#"[{{"id": "t-1", "tool": "claude", "transcript_path": "/t/{A}.jsonl"}},
               {{"id": "t-2", "tool": "claude", "claude_session_id": "{E}", "archived": true}},
               {{"id": "t-3", "title": "billing", "tool": "claude", "claude_session_id": "{C}"}}]"#
        );
        let l = vec![Listing {
            source: Source::AgentDeck,
            rows: parse_agent_deck(&json).unwrap(),
        }];
        let tracked = |id: &str| [A, E, C].contains(&id);
        let m = match_rows(&[], &l, &tracked, &all);
        assert!(m.unmatched.is_empty(), "{:?}", m.unmatched);
        assert_eq!(m.already_in_rlord, 2);
        // Narrowed to `billing`: only that one counts.
        let only = |e: &External| e.title.as_deref() == Some("billing");
        assert_eq!(match_rows(&[], &l, &tracked, &only).already_in_rlord, 1);
    }

    #[test]
    fn reads_rfc3339_times() {
        // 2026-11-10T17:00:00Z
        let t = 1_794_330_000_000;
        assert_eq!(parse_rfc3339("2026-11-10T17:00:00Z"), Some(t));
        assert_eq!(parse_rfc3339("2026-11-10T09:00:00-08:00"), Some(t));
        assert_eq!(parse_rfc3339("2026-11-10T18:30:00.25+01:30"), Some(t + 250));
        assert_eq!(parse_rfc3339("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_rfc3339("yesterday"), None);
        assert_eq!(parse_rfc3339("2026-13-10T17:00:00Z"), None);
    }

    /// A made-up setup that grew messy: nested groups, stale sessions,
    /// near-duplicate titles.
    const MESSY: &str = r#"[
      {"id": "m1", "title": "auth-fix", "group": "work/api/auth", "tool": "claude",
       "status": "idle", "last_activity_at": "2026-12-07T10:00:00Z"},
      {"id": "m2", "title": "Auth fix 2", "group": "work/api/auth", "tool": "claude",
       "status": "stopped", "last_activity_at": "2026-09-01T10:00:00Z"},
      {"id": "m3", "title": "auth-fix-copy", "group": "work/api", "tool": "claude",
       "status": "stopped"},
      {"id": "m4", "title": "billing", "group": "work", "tool": "codex",
       "status": "stopped", "last_activity_at": "2026-12-01T10:00:00Z"},
      {"id": "m5", "title": "scratch", "group": "my-sessions", "tool": "shell"},
      {"id": "m6", "title": "old", "group": "attic/2025", "tool": "claude",
       "status": "stopped", "archived": true},
      {"id": "m7", "title": "loose", "group": "", "tool": "gemini", "status": "waiting",
       "last_activity_at": "2026-01-01T10:00:00Z"}
    ]"#;

    #[test]
    fn summarises_the_setup() {
        let l = Listing {
            source: Source::AgentDeck,
            rows: parse_agent_deck(MESSY).unwrap(),
        };
        let now = parse_rfc3339("2026-12-08T10:00:00Z").unwrap();
        // m3's conversation was found by the scan: its activity is known.
        let act = |e: &External| {
            if e.id == "m3" {
                parse_rfc3339("2026-10-01T10:00:00Z")
            } else {
                e.last_activity_ms
            }
        };
        let s = setup_summary(&l, &act, now, 30);
        assert_eq!((s.sessions, s.archived), (7, 1));
        // m1, m7 running; m5 didn't say.
        assert_eq!((s.running, s.running_unknown), (2, 1));
        assert_eq!(s.tools["claude"], 3);
        assert_eq!(s.tools.get("gemini"), Some(&1));
        // m2 and m3 are stale; m7 is old but running; m5 unknown.
        assert_eq!((s.stale, s.activity_unknown), (2, 1));
        assert_eq!(s.max_depth, 3);
        // m5 (catch-all) and m7 (none).
        assert_eq!(s.ungrouped, 2);
        let g: Vec<(&str, usize, usize, usize)> = s
            .groups
            .iter()
            .map(|g| (g.path.as_str(), g.depth, g.sessions, g.stale))
            .collect();
        assert_eq!(
            g,
            [
                // A parent with no session of its own is in the tree.
                ("attic", 1, 0, 0),
                ("attic/2025", 2, 0, 0),
                ("my-sessions", 1, 1, 0),
                ("work", 1, 1, 0),
                ("work/api", 2, 1, 1),
                ("work/api/auth", 3, 2, 1),
            ]
        );
        assert_eq!((s.groups[0].archived, s.groups[1].archived), (0, 1));
        assert_eq!(s.duplicates, [["auth-fix", "Auth fix 2", "auth-fix-copy"]]);
    }

    #[test]
    fn an_absent_manager_is_quiet_and_a_failing_one_is_reported() {
        assert_eq!(list(&|_, _| Ran::Absent), Found::default());
        // Installed but failing, or printing what can't be read: no
        // sessions, and it may still run the conversation.
        for ran in [
            Ran::Failed,
            Ran::Printed("agent-deck: command failed".into()),
            Ran::Printed(String::new()),
            Ran::Printed("[{\"id\": \"x\"".into()),
        ] {
            let f = list(&|_, _| ran.clone());
            assert!(f.listings.is_empty());
            assert_eq!(f.unreadable, [Source::AgentDeck]);
        }
        assert_eq!(
            unreadable_warning(Source::AgentDeck),
            "Agent Deck couldn't be read: if this conversation runs there, stop it there first"
        );
        let m = match_rows(&[cand(A, "/a.jsonl")], &[], &|_| false, &all);
        assert_eq!(m.by_candidate, vec![None]);
        assert!(m.unmatched.is_empty());
    }
}
