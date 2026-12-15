//! The check for a new rlord release (`rlord_core::releases`).
//! Plain code: at daemon start when the last check that worked is
//! `releases::INTERVAL_MS` (four hours) old, then at most that often, a
//! thread asks GitHub (through `gh` or `curl`, off the DB lock and off
//! every request) for the newest release on the `[update] channel`, and
//! keeps it in kv. `update.status` hands it to the TUI, which shows
//! "↑ X.Y.Z available" when it is newer than itself; every agent
//! session's bar and the overlord's show "↑ X.Y.Z" (`notice`, pushed by
//! `bar.rs`). `[update] check = false`: never asked, no notice.
//!
//! A failed check keeps the last answer, and its time isn't kept as a
//! check, so the next hourly wake tries again. It is not silent: its
//! error (gh's and curl's, credentials taken out) and time are kept
//! (`LAST_ERROR`, `LAST_TRY`), and logged at warn at most once a day
//! (`WARNED_AT`). `update.check` (`rlord update --check`) checks at once
//! and reports.

use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use serde_json::{json, Value};

use rlord_core::config::Config;
use rlord_core::db::Db;
use rlord_core::releases::{self, Fetched, Install};
use rlord_core::types::now_ms;

use crate::Daemon;

/// When the last check that worked was made (ms).
pub const LAST_AT: &str = "update_check:last_at";
/// The newest release it found (`1.2.3`); none when it found none.
pub const LATEST: &str = "update_check:latest";
/// The channel it looked on (`stable`, or `dev` with dev builds): another
/// one makes `LATEST` stale and a check due.
pub const CHANNEL: &str = "update_check:channel";
/// How the last check that worked got its answer (`gh`, `curl`).
pub const VIA: &str = "update_check:via";
/// When the last check was tried (ms), whether it worked or not.
pub const LAST_TRY: &str = "update_check:last_try";
/// Why the last check failed (gh's and curl's errors, `releases::redact`
/// ed); removed by one that works.
pub const LAST_ERROR: &str = "update_check:last_error";
/// When a failure was last logged at warn (ms): at most once a day.
pub const WARNED_AT: &str = "update_check:warned_at";
/// Between looks at whether a check is due (and a failed one's retry).
const WAKE: Duration = Duration::from_secs(60 * 60);
/// Between two warnings about failed checks.
const WARN_EVERY_MS: i64 = 24 * 60 * 60 * 1000;

pub fn start(d: &Arc<Daemon>) {
    let d = Arc::downgrade(d);
    // The daemon's own install decides whether dev builds count.
    let install = Install::own();
    // What a check cut short (a daemon killed mid-fetch) left there.
    rlord_core::process::sweep(&releases::scratch_dir());
    std::thread::spawn(move || loop {
        let Some(d) = d.upgrade() else { return };
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            tick(&d, now_ms(), install, releases::fetch)
        }));
        match r {
            Ok(Ok(true)) => found_new(&d),
            Ok(Ok(false)) => {}
            Ok(Err(e)) => tracing::debug!(error = %e, "the update check"),
            Err(_) => tracing::warn!("the update check panicked"),
        }
        drop(d);
        std::thread::sleep(WAKE);
    });
}

/// The newest release known changed: the TUI asks for it, the bars show
/// it.
fn found_new(d: &Daemon) {
    d.notify_update();
    crate::bar::wake();
}

/// The channel as the check sees it: `dev` only when dev builds count
/// for this install (`releases::dev_builds`).
fn channel(d: &Daemon, install: Install) -> &'static str {
    channel_of(&d.config(), install)
}

fn channel_of(cfg: &Config, install: Install) -> &'static str {
    if releases::dev_builds(&cfg.update.channel, install) {
        "dev"
    } else {
        "stable"
    }
}

/// One look: when the check is on and due (`INTERVAL_MS` since the last
/// that worked, or another channel), fetch (no lock held) and keep the
/// answer. Whether the newest release known changed. A DB error skips the
/// look.
fn tick(
    d: &Daemon,
    now: i64,
    install: Install,
    fetch: impl FnOnce() -> Result<Fetched>,
) -> Result<bool> {
    if !d.config().update.check {
        return Ok(false);
    }
    let chan = channel(d, install);
    let (last_at, last_chan) = {
        let db = d.db();
        (
            db.kv_get(LAST_AT)?.and_then(|v| v.parse().ok()),
            db.kv_get(CHANNEL)?,
        )
    };
    if !releases::due(last_at, now) && last_chan.as_deref() == Some(chan) {
        return Ok(false);
    }
    let found = fetch();
    let changed = record(&d.db(), now, found, chan);
    forget_notice(d);
    changed
}

/// Whether a failure at `now` is logged at warn: none was in the last day
/// (or the clock went back past it).
fn should_warn(warned_at: Option<i64>, now: i64) -> bool {
    warned_at.is_none_or(|t| now - t >= WARN_EVERY_MS || t > now)
}

/// Keep a check's result. One that worked: its time, channel and way, and
/// the newest release (or none); the last error goes, and so does the
/// last warning's time (the next failure warns at once). A failure: its time
/// and error only (the last answer stays; tried again next wake), logged
/// at warn at most once a day. Whether the newest release changed.
fn record(db: &Db, now: i64, found: Result<Fetched>, chan: &str) -> Result<bool> {
    let found = match found {
        Ok(f) => f,
        Err(e) => {
            let msg = releases::redact(&format!("{e:#}"));
            // (Whether to warn is decided in the same transaction that
            // records it: two failing checks at once warn once.)
            let warn = db.atomically(|| {
                let warned_at = db.kv_get(WARNED_AT)?.and_then(|v| v.parse::<i64>().ok());
                let warn = should_warn(warned_at, now);
                db.kv_set(LAST_TRY, &now.to_string())?;
                db.kv_set(LAST_ERROR, &msg)?;
                if warn {
                    db.kv_set(WARNED_AT, &now.to_string())?;
                }
                Ok(warn)
            })?;
            if warn {
                tracing::warn!(
                    error = %msg,
                    "checking for a new rlord release failed (tried again hourly; \
                     `rlord update --check` checks now and says why)"
                );
            } else {
                tracing::debug!(error = %msg, "checking for a new rlord release");
            }
            return Ok(false);
        }
    };
    let newest = releases::newest(&found.releases, chan == "dev");
    let before = db.kv_get(LATEST)?;
    db.atomically(|| {
        db.kv_set(LAST_AT, &now.to_string())?;
        db.kv_set(LAST_TRY, &now.to_string())?;
        db.kv_set(CHANNEL, chan)?;
        db.kv_set(VIA, found.via.as_str())?;
        db.kv_delete(LAST_ERROR)?;
        db.kv_delete(WARNED_AT)?;
        match &newest {
            Some(v) => db.kv_set(LATEST, v),
            None => db.kv_delete(LATEST),
        }
    })?;
    Ok(before != newest)
}

/// `update.status`: the newest release the last check found (null when
/// none, the check is off, or it was on another channel), when that
/// check ran, and the last try and its error if it failed.
pub fn status(d: &Daemon) -> Result<Value> {
    status_for(d, Install::own())
}

fn status_for(d: &Daemon, install: Install) -> Result<Value> {
    status_in(&d.db(), &d.config(), install)
}

fn status_in(db: &Db, cfg: &Config, install: Install) -> Result<Value> {
    if !cfg.update.check {
        return Ok(json!({"latest": null, "checked_at": null}));
    }
    let chan = channel_of(cfg, install);
    let num = |k: &str| -> Result<Option<i64>> { Ok(db.kv_get(k)?.and_then(|v| v.parse().ok())) };
    let (last_try, last_error) = (num(LAST_TRY)?, db.kv_get(LAST_ERROR)?);
    if db.kv_get(CHANNEL)?.as_deref() != Some(chan) {
        return Ok(json!({"latest": null, "checked_at": null,
                         "last_try": last_try, "last_error": last_error}));
    }
    Ok(json!({
        "latest": db.kv_get(LATEST)?,
        "checked_at": num(LAST_AT)?,
        "via": db.kv_get(VIA)?,
        "last_try": last_try,
        "last_error": last_error,
    }))
}

/// What the bars show (`bar.rs`): the newest release known, when it is
/// newer than this rlord and the check is on, and how to update.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    pub version: String,
    pub command: &'static str,
}

/// The bars' notice now (`Notice`); None: none to show. Worked out once
/// and kept (`Daemon::update_notice`) until a check or a config change
/// (`forget_notice`): the bar thread asks on every pass.
pub fn notice(d: &Daemon) -> Option<Notice> {
    let lock = || d.update_notice.lock().unwrap_or_else(|e| e.into_inner());
    let gen = {
        let c = lock();
        if let Some(n) = c.1.as_ref() {
            return n.clone();
        }
        c.0
    };
    // (Worked out with the cache unlocked: never held with the DB's lock.
    // Kept only if not forgotten meanwhile.)
    let n = notice_in(&d.db(), &d.config());
    let mut c = lock();
    if c.0 == gen {
        c.1 = Some(n.clone());
    }
    n
}

/// The kept notice is stale: worked out again when next asked.
pub fn forget_notice(d: &Daemon) {
    let mut c = d.update_notice.lock().unwrap_or_else(|e| e.into_inner());
    c.0 += 1;
    c.1 = None;
}

/// `notice`, from a DB already held (not kept).
pub fn notice_in(db: &Db, cfg: &Config) -> Option<Notice> {
    let install = Install::own();
    notice_from(
        &status_in(db, cfg, install).ok()?,
        env!("CARGO_PKG_VERSION"),
        install,
    )
}

fn notice_from(status: &Value, current: &str, install: Install) -> Option<Notice> {
    let latest = status["latest"].as_str()?;
    releases::newer(latest, current).then(|| Notice {
        version: latest.to_string(),
        command: install.command(),
    })
}

/// `update.check`: check now, whatever the schedule (and even with the
/// check off: the user asked), keep the result as a scheduled check
/// would, and report (`report`).
pub fn check_now(d: &Daemon) -> Result<Value> {
    check_now_with(d, Install::own(), now_ms(), releases::fetch)
}

/// `check_now`, given the install, the time and the fetch. The report is
/// this check's own result (a scheduled check may record another at the
/// same time); only after a failure does it add, from kv, what the last
/// check that worked found.
fn check_now_with(
    d: &Daemon,
    install: Install,
    now: i64,
    fetch: impl FnOnce() -> Result<Fetched>,
) -> Result<Value> {
    let chan = channel(d, install);
    // The last check that worked, before this one: for a failure's report.
    let before = {
        let db = d.db();
        let same_chan = db.kv_get(CHANNEL)?.as_deref() == Some(chan);
        let at = db.kv_get(LAST_AT)?.and_then(|v| v.parse::<i64>().ok());
        same_chan.then(|| -> Result<_> { Ok((db.kv_get(LATEST)?, at, db.kv_get(VIA)?)) })
    }
    .transpose()?;
    let found = fetch();
    let mine = match &found {
        Ok(f) => Ok((
            releases::newest(&f.releases, chan == "dev"),
            f.via.as_str().to_string(),
        )),
        Err(e) => Err(releases::redact(&format!("{e:#}"))),
    };
    let changed = record(&d.db(), now, found, chan)?;
    forget_notice(d);
    if changed {
        found_new(d);
    }
    let (latest, checked_at, via, error) = match mine {
        Ok((latest, via)) => (latest, Some(now), Some(via), None),
        Err(e) => match before {
            Some((latest, at, via)) => (latest, at, via, Some(e)),
            None => (None, None, None, Some(e)),
        },
    };
    Ok(report(&Report {
        current: env!("CARGO_PKG_VERSION"),
        channel: chan,
        check_on: d.config().update.check,
        latest,
        checked_at,
        via,
        tried_at: now,
        error,
        command: install.command(),
        by: "daemon",
    }))
}

/// `rlord update --check` with no daemon: the same check in this process
/// (its environment, not the daemon's), nothing kept.
pub fn check_here(cfg: &rlord_core::config::Config) -> Value {
    let install = Install::own();
    let dev = releases::dev_builds(&cfg.update.channel, install);
    let now = now_ms();
    let (latest, checked_at, via, error) = match releases::fetch() {
        Ok(f) => (
            releases::newest(&f.releases, dev),
            Some(now),
            Some(f.via.as_str().to_string()),
            None,
        ),
        Err(e) => (None, None, None, Some(releases::redact(&format!("{e:#}")))),
    };
    report(&Report {
        current: env!("CARGO_PKG_VERSION"),
        channel: if dev { "dev" } else { "stable" },
        check_on: cfg.update.check,
        latest,
        checked_at,
        via,
        tried_at: now,
        error,
        command: install.command(),
        by: "this rlord (no daemon running)",
    })
}

/// What `report` is made from.
struct Report<'a> {
    current: &'a str,
    channel: &'a str,
    check_on: bool,
    /// The newest release the last check that worked found.
    latest: Option<String>,
    /// When that check ran.
    checked_at: Option<i64>,
    via: Option<String>,
    /// When this check ran.
    tried_at: i64,
    /// Why this check failed (None: it worked).
    error: Option<String>,
    command: &'a str,
    by: &'a str,
}

fn report(r: &Report) -> Value {
    let newer = r
        .latest
        .as_deref()
        .is_some_and(|l| releases::newer(l, r.current));
    json!({
        "ok": r.error.is_none(),
        "current": r.current,
        "channel": r.channel,
        "check": r.check_on,
        "latest": r.latest,
        "newer": newer,
        "checked_at": r.checked_at,
        "via": r.via,
        "tried_at": r.tried_at,
        "error": r.error,
        "command": r.command,
        "by": r.by,
    })
}

/// `rlord update --check`'s text for `update.check`'s answer (`now`: for
/// the ages), and whether the check worked.
pub fn check_text(v: &Value, now: i64) -> (String, bool) {
    use rlord_core::timefmt::{fmt_ts, rel_age_at};
    let when = |ms: i64| format!("{} ({} ago)", fmt_ts(ms), rel_age_at(ms, now));
    let ok = v["ok"] == true;
    let s = |k: &str| v[k].as_str().unwrap_or("");
    let chan = s("channel");
    let mut out = format!("rlord {}\n", s("current"));
    if ok {
        match v["latest"].as_str() {
            Some(l) if v["newer"] == true => out.push_str(&format!(
                "newest on {chan}: {l}, newer than this one: update with `{}`\n",
                s("command")
            )),
            Some(l) => out.push_str(&format!("newest on {chan}: {l}: up to date\n")),
            None => out.push_str(&format!("no release found on {chan}\n")),
        }
        if let Some(t) = v["checked_at"].as_i64() {
            out.push_str(&format!(
                "checked {} through {}, by {}\n",
                when(t),
                s("via"),
                s("by")
            ));
        }
    } else {
        let tried = v["tried_at"].as_i64().unwrap_or(now);
        out.push_str(&format!(
            "the check failed {}, by {}:\n  {}\n",
            when(tried),
            s("by"),
            s("error")
        ));
        match (v["checked_at"].as_i64(), v["latest"].as_str()) {
            (Some(t), Some(l)) => out.push_str(&format!(
                "last check that worked: {}, through {}: newest {l}\n",
                when(t),
                s("via")
            )),
            (Some(t), None) => out.push_str(&format!(
                "last check that worked: {}: no release found\n",
                when(t)
            )),
            _ => {}
        }
        out.push_str(
            "a daemon started by launchd or systemd doesn't see your shell's PATH or proxy \
             settings: see \"Updating\" in docs/guide.md\n",
        );
    }
    if v["check"] == false {
        out.push_str("automatic checks are off ([update] check = false): no notice is shown\n");
    }
    (out, ok)
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::anyhow;
    use rlord_core::config::Config;
    use rlord_core::releases::Via;

    fn daemon() -> Arc<Daemon> {
        Daemon::new(Db::open_in_memory().unwrap(), Config::default())
    }

    fn canned() -> Result<Fetched> {
        Ok(Fetched {
            releases: releases::parse_gh(
                r#"[{"tagName":"v1.22.0-dev.1","isPrerelease":true},
                    {"tagName":"v1.21.0","isPrerelease":false}]"#,
            )?,
            via: Via::Gh,
        })
    }

    fn status(d: &Daemon) -> Result<Value> {
        status_for(d, Install::Script)
    }

    fn tick(d: &Daemon, now: i64, fetch: impl FnOnce() -> Result<Fetched>) -> bool {
        super::tick(d, now, Install::Script, fetch).unwrap()
    }

    #[test]
    fn checks_every_four_hours_and_keeps_the_last_answer() {
        let d = daemon();
        let every = releases::INTERVAL_MS;
        assert_eq!(every, 4 * 60 * 60 * 1000);
        let t0 = 100 * every;
        assert!(tick(&d, t0, canned), "first check: found");
        assert_eq!(status(&d).unwrap()["latest"], "1.21.0");
        assert_eq!(status(&d).unwrap()["checked_at"], t0);
        assert_eq!(status(&d).unwrap()["via"], "gh");
        // Not due within four hours: no fetch at all.
        assert!(!tick(&d, t0 + every - 1, || panic!("fetched too soon")));
        // Four hours on, a failure: the answer and its time stay; the
        // error and the try are kept.
        assert!(!tick(&d, t0 + every, || Err(anyhow!("offline"))));
        let st = status(&d).unwrap();
        assert_eq!(st["latest"], "1.21.0");
        assert_eq!(st["checked_at"], t0);
        assert_eq!(st["last_try"], t0 + every);
        assert_eq!(st["last_error"], "offline");
        // So the next wake (an hour on) tries again.
        let hour = 60 * 60 * 1000;
        let mut fetched = false;
        let again = || {
            fetched = true;
            canned()
        };
        // The same answer again: nothing changed; the error is gone.
        assert!(!tick(&d, t0 + every + hour, again));
        assert!(fetched, "a failure is retried at the next wake");
        let st = status(&d).unwrap();
        assert_eq!(st["checked_at"], t0 + every + hour);
        assert_eq!(st["last_error"], Value::Null);
        // That success waits four hours.
        assert!(!tick(&d, t0 + 2 * every, || panic!("fetched too soon")));
    }

    /// A failure is kept (its error, redacted) and warned about at most
    /// once a day, however often it is retried.
    #[test]
    fn failures_are_kept_and_warned_once_a_day() {
        let db = Db::open_in_memory().unwrap();
        let hour = 60 * 60 * 1000;
        let t0 = 1_000 * WARN_EVERY_MS;
        let fail = || Err(anyhow!("gh: no; curl: http://me:pw@proxy:8080 refused"));
        assert!(!record(&db, t0, fail(), "stable").unwrap());
        let kv = |k| db.kv_get(k).unwrap();
        assert_eq!(
            kv(LAST_ERROR).as_deref(),
            Some("gh: no; curl: http://***@proxy:8080 refused")
        );
        assert_eq!(kv(LAST_TRY), Some(t0.to_string()));
        assert_eq!(kv(WARNED_AT), Some(t0.to_string()), "warned");
        assert_eq!(kv(LAST_AT), None, "not a check that worked");
        // Hourly retries that fail: kept, not warned again within the day.
        for h in 1..24 {
            record(&db, t0 + h * hour, fail(), "stable").unwrap();
            assert_eq!(kv(WARNED_AT), Some(t0.to_string()), "hour {h}");
        }
        assert_eq!(kv(LAST_TRY), Some((t0 + 23 * hour).to_string()));
        // A day on: warned again.
        record(&db, t0 + 24 * hour, fail(), "stable").unwrap();
        assert_eq!(kv(WARNED_AT), Some((t0 + 24 * hour).to_string()));
        assert!(should_warn(None, 5));
        assert!(should_warn(Some(10), 5), "the clock went back");
        assert!(!should_warn(Some(5), 5 + WARN_EVERY_MS - 1));
        // One that works clears the error, and the warning's time: the
        // next run of failures warns at once, not a day after the last.
        assert!(record(&db, t0 + 25 * hour, canned(), "stable").unwrap());
        assert_eq!(kv(LAST_ERROR), None);
        assert_eq!(kv(WARNED_AT), None);
        assert_eq!(kv(VIA).as_deref(), Some("gh"));
        record(&db, t0 + 26 * hour, fail(), "stable").unwrap();
        assert_eq!(kv(WARNED_AT), Some((t0 + 26 * hour).to_string()));
    }

    #[test]
    fn the_switch_is_respected() {
        let d = daemon();
        d.update_config(|c| c.update.check = false);
        assert!(!tick(&d, 1, || panic!("checked while off")));
        assert_eq!(status(&d).unwrap()["latest"], Value::Null);
        // A result from before it was turned off isn't shown either.
        d.db().kv_set(CHANNEL, "stable").unwrap();
        d.db().kv_set(LATEST, "9.9.9").unwrap();
        assert_eq!(status(&d).unwrap()["latest"], Value::Null);
        assert_eq!(notice(&d), None, "no notice on the bars");
        d.update_config(|c| c.update.check = true);
        assert_eq!(notice(&d).map(|n| n.version), Some("9.9.9".to_string()));
    }

    /// `update.check` reports its own fetch (not what kv holds after it);
    /// a failure adds what the last check that worked found.
    #[test]
    fn check_now_reports_its_own_result() {
        let d = daemon();
        let v = check_now_with(&d, Install::Script, 5_000, canned).unwrap();
        assert_eq!(v["ok"], true);
        assert_eq!(v["latest"], "1.21.0");
        assert_eq!(v["checked_at"], 5_000);
        assert_eq!(v["via"], "gh");
        assert_eq!(v["error"], Value::Null);
        // Kept as a scheduled check would.
        assert_eq!(d.db().kv_get(LAST_AT).unwrap().as_deref(), Some("5000"));
        // Another check, another answer: reported from the fetch itself.
        let other = || {
            Ok(Fetched {
                releases: releases::parse_gh(r#"[{"tagName":"v1.30.0","isPrerelease":false}]"#)
                    .unwrap(),
                via: Via::Curl,
            })
        };
        let v = check_now_with(&d, Install::Script, 6_000, other).unwrap();
        assert_eq!(
            (v["latest"].clone(), v["via"].clone()),
            (json!("1.30.0"), json!("curl"))
        );
        // A failure: its own error; the last check that worked from kv.
        let v = check_now_with(&d, Install::Script, 7_000, || Err(anyhow!("offline"))).unwrap();
        assert_eq!(v["ok"], false);
        assert_eq!(v["error"], "offline");
        assert_eq!(v["tried_at"], 7_000);
        assert_eq!(v["latest"], "1.30.0");
        assert_eq!(v["checked_at"], 6_000);
        assert_eq!(v["via"], "curl");
    }

    /// The bars' notice is worked out once and kept, until a check or a
    /// config change.
    #[test]
    fn the_notice_is_kept_until_a_check_or_config_change() {
        let d = daemon();
        assert_eq!(notice(&d), None);
        // Written behind its back: still the kept answer.
        d.db().kv_set(CHANNEL, "stable").unwrap();
        d.db().kv_set(LATEST, "9.9.9").unwrap();
        assert_eq!(notice(&d), None, "kept");
        // A config change: worked out again.
        d.update_config(|c| c.update.channel = "stable".into());
        assert_eq!(notice(&d).map(|n| n.version).as_deref(), Some("9.9.9"));
        // A check: again.
        super::tick(&d, 1, Install::Script, canned).unwrap();
        assert_eq!(notice(&d), None, "1.21.0 isn't newer");
    }

    /// The bars' notice: only a release newer than the running rlord.
    #[test]
    fn the_bar_notice_is_for_a_newer_release() {
        let st = |l: Option<&str>| json!({"latest": l});
        let n = |l, cur| notice_from(&st(l), cur, Install::Homebrew);
        assert_eq!(
            n(Some("1.29.0"), "1.28.0"),
            Some(Notice {
                version: "1.29.0".into(),
                command: "brew upgrade rlord"
            })
        );
        // After an update to it (the daemon restarts on the new binary):
        // none.
        assert_eq!(n(Some("1.29.0"), "1.29.0"), None);
        assert_eq!(n(Some("1.27.0"), "1.28.0"), None);
        assert_eq!(n(None, "1.28.0"), None);
    }

    /// The answer belongs to the channel it was found on: on another
    /// channel it isn't shown, and a check is due at once.
    #[test]
    fn another_channel_checks_again() {
        let d = daemon();
        // Last checked (just now) on the dev channel: found a dev build.
        let db = d.db();
        assert!(record(&db, 1000, canned(), "dev").unwrap());
        assert_eq!(db.kv_get(LATEST).unwrap().as_deref(), Some("1.22.0-dev.1"));
        drop(db);
        // Now on stable: not shown, and checked within the day.
        assert_eq!(status(&d).unwrap()["latest"], Value::Null);
        assert!(tick(&d, 2000, canned));
        assert_eq!(status(&d).unwrap()["latest"], "1.21.0");
        assert_eq!(d.db().kv_get(CHANNEL).unwrap().as_deref(), Some("stable"));
    }

    #[test]
    fn a_check_that_finds_nothing_clears_the_answer() {
        let db = Db::open_in_memory().unwrap();
        assert!(record(&db, 1, canned(), "stable").unwrap());
        // Only dev builds (or drafts) out on stable: nothing to offer.
        let none = Ok(Fetched {
            releases: releases::parse_gh(r#"[{"tagName":"v1.23.0-dev.1","isPrerelease":true}]"#)
                .unwrap(),
            via: Via::Curl,
        });
        assert!(record(&db, 2, none, "stable").unwrap());
        assert_eq!(db.kv_get(LATEST).unwrap(), None);
        assert_eq!(db.kv_get(LAST_AT).unwrap().as_deref(), Some("2"));
        assert_eq!(db.kv_get(VIA).unwrap().as_deref(), Some("curl"));
    }

    /// Dev builds count only for get.sh's copy: Homebrew, cargo and the
    /// packages only get stable releases.
    #[test]
    fn dev_builds_only_for_a_script_install() {
        for install in [Install::Homebrew, Install::Cargo, Install::Package] {
            let d = daemon();
            d.update_config(|c| c.update.channel = "dev".into());
            assert!(super::tick(&d, 1, install, canned).unwrap());
            assert_eq!(
                status_for(&d, install).unwrap()["latest"],
                "1.21.0",
                "{install:?}"
            );
        }
        let d = daemon();
        d.update_config(|c| c.update.channel = "dev".into());
        assert!(super::tick(&d, 1, Install::Script, canned).unwrap());
        assert_eq!(
            status(&d).unwrap()["latest"],
            if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
                "1.22.0-dev.1"
            } else {
                "1.21.0"
            }
        );
    }

    fn rep(error: Option<&str>, latest: Option<&str>, checked_at: Option<i64>) -> Value {
        report(&Report {
            current: "1.28.0",
            channel: "stable",
            check_on: true,
            latest: latest.map(str::to_string),
            checked_at,
            via: Some("curl".into()),
            tried_at: 7_200_000,
            error: error.map(str::to_string),
            command: "rlord update",
            by: "daemon",
        })
    }

    /// `rlord update --check`'s text: version, newest, when and how, or
    /// why it failed.
    #[test]
    fn the_check_report_reads() {
        let now = 7_200_000 + 60_000;
        let (t, ok) = check_text(&rep(None, Some("1.29.0"), Some(7_200_000)), now);
        assert!(ok);
        assert_eq!(
            t,
            "rlord 1.28.0\n\
             newest on stable: 1.29.0, newer than this one: update with `rlord update`\n\
             checked 1970-01-01 02:00:00Z (1m ago) through curl, by daemon\n"
        );
        let (t, _) = check_text(&rep(None, Some("1.28.0"), Some(7_200_000)), now);
        assert!(t.contains("newest on stable: 1.28.0: up to date"), "{t}");
        let (t, _) = check_text(&rep(None, None, Some(7_200_000)), now);
        assert!(t.contains("no release found on stable"), "{t}");
        // Failed: the error, and what the last check that worked found.
        let (t, ok) = check_text(
            &rep(
                Some("gh: not found; curl: (6) Could not resolve host"),
                Some("1.27.0"),
                Some(3_600_000),
            ),
            now,
        );
        assert!(!ok);
        assert!(
            t.contains(
                "the check failed 1970-01-01 02:00:00Z (1m ago), by daemon:\n  \
                 gh: not found; curl: (6) Could not resolve host\n"
            ),
            "{t}"
        );
        assert!(t.contains("last check that worked: 1970-01-01 01:00:00Z (1h ago), through curl: newest 1.27.0"), "{t}");
        assert!(t.contains("proxy"), "points at the launchd note: {t}");
        // Never checked, and off.
        let mut v = rep(Some("offline"), None, None);
        v["check"] = json!(false);
        let (t, _) = check_text(&v, now);
        assert!(!t.contains("last check that worked"), "{t}");
        assert!(t.contains("automatic checks are off"), "{t}");
    }
}
