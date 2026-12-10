//! A session's status in words: what the TUI's details card, its hover
//! popup, `rlord show` and the desktop web page's details panel say about
//! a list row (the row as `session.list` gives it). Plain text, no
//! colours: the TUI adds its own (`tui::statustext`); the daemon hands the
//! sentences to the web page (`session.details`), so no screen words them
//! differently.

use serde_json::Value;

use crate::timefmt::rel_age_at;

/// What each stored status means.
pub const MEANINGS: [(&str, &str); 6] = [
    ("working", "the agent is working"),
    (
        "waiting_input",
        "blocked on a permission prompt or a question",
    ),
    ("idle", "it finished; the next prompt is yours"),
    ("starting", "the agent is starting"),
    ("stopped", "not running (can be resumed)"),
    ("error", "it failed to start (Enter starts it again)"),
];

/// The status the list shows: a usage limit, then background work, else
/// the stored status.
pub fn shown(s: &Value) -> &str {
    s["shown_status"]
        .as_str()
        .or(s["status"].as_str())
        .unwrap_or("-")
}

/// The status itself, after its mark: what it means.
pub fn status_sentence(s: &Value, now: i64) -> String {
    let l = &s["limit"];
    let shown = shown(s);
    // A failed start: what its pane showed when it died.
    if shown == "error" && !s["start_error"].is_null() {
        let e = &s["start_error"];
        let exit = e["exit"]
            .as_i64()
            .map(|c| format!(" (exit {c})"))
            .unwrap_or_default();
        let said: Vec<&str> = e["text"]
            .as_str()
            .unwrap_or("")
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .collect();
        let said = if said.is_empty() {
            String::new()
        } else {
            format!(": {}", said.join(" · "))
        };
        return format!("it failed to start{exit}{said}. Enter starts it again.");
    }
    if shown == "limited" {
        let until = l["until"].as_str().unwrap_or("?");
        let resume = if l["resume"] == true {
            " It resumes by itself."
        } else {
            ""
        };
        return if l["reset"] == true {
            format!("its usage limit just reset.{resume}")
        } else {
            format!("stopped on a usage limit until {until}.{resume}")
        };
    }
    if shown == "background" {
        let n = s["async_tasks"].as_u64().unwrap_or(0);
        let tasks: Vec<&Value> = s["async_work"]
            .as_array()
            .map(|a| a.iter().collect())
            .unwrap_or_default();
        let labels: Vec<&str> = tasks.iter().filter_map(|t| t["label"].as_str()).collect();
        let oldest = tasks
            .iter()
            .filter_map(|t| t["started_at"].as_i64())
            .filter(|t| *t > 0)
            .min();
        let mut out = format!(
            "waiting on {n} background task{}",
            if n == 1 { "" } else { "s" }
        );
        if !labels.is_empty() {
            out.push_str(": ");
            out.push_str(&labels.join(", "));
            if n as usize > labels.len() {
                out.push_str(&format!(", +{} more", n as usize - labels.len()));
            }
        }
        if let Some(t) = oldest {
            out.push_str(&format!(", started {} ago", rel_age_at(t, now)));
        }
        out.push_str(". Its turn is over; it goes on when they finish.");
        return out;
    }
    match MEANINGS.iter().find(|(k, _)| *k == shown) {
        Some((_, what)) => format!("{what}."),
        None if matches!(shown, "-" | "") => "rlord doesn't know this session's state yet.".into(),
        None => format!("{shown} (not known to this rlord version)."),
    }
}

/// How a Remote Control state is drawn: on, quiet (on its way, or not
/// yet), or a failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    On,
    Quiet,
    Bad,
}

/// Each Remote Control state the list draws a ⇄ for: its tone and what
/// it means. None: no mark (off, or a state the list doesn't draw).
pub fn remote_words(r: &Value) -> Option<(Tone, String)> {
    let why = r["reason"].as_str();
    Some(match r["state"].as_str()? {
        "on" => (
            Tone::On,
            "Remote Control connected: reachable from the Claude app.".into(),
        ),
        "connecting" => (Tone::Quiet, "Remote Control connecting.".into()),
        "pending" => (
            Tone::Quiet,
            format!(
                "Remote Control on, not connected yet: {}.",
                why.unwrap_or("needs a restart")
            ),
        ),
        "stopped" => (
            Tone::Quiet,
            "Remote Control on: connects when the session starts.".into(),
        ),
        "disconnecting" => (
            Tone::Quiet,
            "Remote Control off: disconnects when the session restarts.".into(),
        ),
        st @ ("failed" | "unavailable") => (
            Tone::Bad,
            format!("Remote Control {st}: {}.", why.unwrap_or("unknown reason")),
        ),
        _ => return None,
    })
}

/// Who controls a session's pane, when it isn't the terminal (`control`
/// on the row: a browser or a phone holds it). None: free, or the
/// terminal's.
pub fn held_elsewhere(c: &Value) -> Option<String> {
    let holder = c["holder"].as_str()?;
    if holder == "terminal" {
        return None;
    }
    let name = c["name"]
        .as_str()
        .filter(|n| !n.is_empty())
        .unwrap_or("another screen");
    let away = if c["away"] == true { " (away)" } else { "" };
    Some(format!(
        "controlled by {name}{away}: open the session and take it over to type in it."
    ))
}

/// Background shells (dev servers, watchers) still running, if any:
/// information, never a status, and no mark in the list.
pub fn shells_sentence(s: &Value, now: i64) -> Option<String> {
    let sh = &s["async_shells"];
    let n = sh["count"].as_u64().filter(|n| *n > 0)?;
    let tasks: Vec<&Value> = sh["tasks"]
        .as_array()
        .map(|a| a.iter().collect())
        .unwrap_or_default();
    let mut out = format!("{n} background shell{}", if n == 1 { "" } else { "s" });
    let items: Vec<String> = tasks
        .iter()
        .filter_map(|t| {
            let label = t["label"].as_str()?;
            Some(match t["started_at"].as_i64().filter(|t| *t > 0) {
                Some(at) => format!("{label} ({} ago)", rel_age_at(at, now)),
                None => label.to_string(),
            })
        })
        .collect();
    if !items.is_empty() {
        out.push_str(": ");
        out.push_str(&items.join(", "));
        if n as usize > items.len() {
            out.push_str(&format!(", +{} more", n as usize - items.len()));
        }
    }
    out.push('.');
    Some(out)
}

/// The details card's status rows: the status in words and any shells
/// (the TUI's card and the web page's details panel).
pub fn describe_status(s: &Value, now: i64) -> Vec<(&'static str, String)> {
    let mut v = vec![("status", status_sentence(s, now))];
    v.extend(shells_sentence(s, now).map(|t| ("shells", t)));
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn shown_prefers_the_lists_status() {
        assert_eq!(shown(&json!({"status": "idle"})), "idle");
        assert_eq!(
            shown(&json!({"status": "idle", "shown_status": "background"})),
            "background"
        );
        assert_eq!(shown(&json!({})), "-");
    }

    #[test]
    fn remote_tones() {
        let on = remote_words(&json!({"state": "on"})).unwrap();
        assert_eq!(on.0, Tone::On);
        let bad = remote_words(&json!({"state": "failed", "reason": "x"})).unwrap();
        assert_eq!(bad, (Tone::Bad, "Remote Control failed: x.".into()));
        assert_eq!(remote_words(&json!({"state": "off"})), None);
    }

    #[test]
    fn describe_status_adds_shells() {
        let s = json!({"status": "working",
                       "async_shells": {"count": 1, "tasks": [{"label": "npm run dev", "started_at": 0}]}});
        let d = describe_status(&s, 0);
        assert_eq!(d[0], ("status", "the agent is working.".to_string()));
        assert_eq!(
            d[1],
            ("shells", "1 background shell: npm run dev.".to_string())
        );
    }
}
