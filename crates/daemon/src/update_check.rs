//! The daily check for a new rlord release (`rlord_core::releases`).
//! Plain code: at daemon start when the last check is a day old, then at
//! most once a day, a thread asks GitHub (through `gh` or `curl`, off the
//! DB lock and off every request) for the newest release on the
//! `[update] channel`, and keeps it in kv. `update.status` hands it to the
//! TUI, which shows "↑ X.Y.Z available" when it is newer than itself.
//! `[update] check = false`: never asked.
//!
//! A failed check is silent (logged at debug): the last answer stays, and
//! its time isn't kept, so the next hourly wake tries again. A successful
//! one waits a day.

use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use serde_json::{json, Value};

use rlord_core::db::Db;
use rlord_core::releases::{self, Release};
use rlord_core::types::now_ms;

use crate::Daemon;

/// When the last check was made (ms).
pub const LAST_AT: &str = "update_check:last_at";
/// The newest release then (`1.2.3`), when one was found.
pub const LATEST: &str = "update_check:latest";
/// Between looks at whether a check is due.
const WAKE: Duration = Duration::from_secs(60 * 60);

pub fn start(d: &Arc<Daemon>) {
    let d = Arc::downgrade(d);
    std::thread::spawn(move || loop {
        let Some(d) = d.upgrade() else { return };
        let changed = tick(&d, now_ms(), releases::fetch);
        if changed {
            d.changed();
        }
        drop(d);
        std::thread::sleep(WAKE);
    });
}

/// One look: when the check is on and due, fetch (no lock held) and keep
/// the answer. Whether the newest release known changed.
fn tick(d: &Daemon, now: i64, fetch: impl FnOnce() -> Result<Vec<Release>>) -> bool {
    let cfg = d.config();
    if !cfg.update.check {
        return false;
    }
    let last_at = d
        .db()
        .kv_get(LAST_AT)
        .ok()
        .flatten()
        .and_then(|v| v.parse().ok());
    if !releases::due(last_at, now) {
        return false;
    }
    let found = fetch();
    let db = d.db();
    record(&db, now, found, releases::dev_builds(&cfg.update.channel))
}

/// Keep a check's result when it worked: its time, and the newest release
/// when it found one. A failure keeps nothing (tried again next wake).
/// Whether the newest release changed.
fn record(db: &Db, now: i64, found: Result<Vec<Release>>, dev_builds: bool) -> bool {
    let newest = match found {
        Ok(list) => releases::newest(&list, dev_builds),
        Err(e) => {
            tracing::debug!(error = %e, "checking for a new rlord release");
            return false;
        }
    };
    if let Err(e) = db.kv_set(LAST_AT, &now.to_string()) {
        tracing::debug!(error = %e, "saving the update check's time");
    }
    let Some(newest) = newest else {
        return false;
    };
    if db.kv_get(LATEST).ok().flatten().as_deref() == Some(newest.as_str()) {
        return false;
    }
    match db.kv_set(LATEST, &newest) {
        Ok(()) => true,
        Err(e) => {
            tracing::debug!(error = %e, "saving the newest release");
            false
        }
    }
}

/// `update.status`: the newest release the last check found (null when
/// none yet, or the check is off) and when that check ran.
pub fn status(d: &Daemon) -> Result<Value> {
    if !d.config().update.check {
        return Ok(json!({"latest": null, "checked_at": null}));
    }
    let db = d.db();
    let checked_at = db.kv_get(LAST_AT)?.and_then(|v| v.parse::<i64>().ok());
    Ok(json!({"latest": db.kv_get(LATEST)?, "checked_at": checked_at}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::anyhow;
    use rlord_core::config::Config;

    fn daemon() -> Arc<Daemon> {
        Daemon::new(Db::open_in_memory().unwrap(), Config::default())
    }

    fn canned() -> Result<Vec<Release>> {
        releases::parse_gh(
            r#"[{"tagName":"v1.22.0-dev.1","isPrerelease":true},
                {"tagName":"v1.21.0","isPrerelease":false}]"#,
        )
    }

    #[test]
    fn checks_daily_and_keeps_the_last_answer() {
        let d = daemon();
        let day = releases::INTERVAL_MS;
        let t0 = 100 * day;
        assert!(tick(&d, t0, canned), "first check: found");
        assert_eq!(status(&d).unwrap()["latest"], "1.21.0");
        assert_eq!(status(&d).unwrap()["checked_at"], t0);
        // Not due within the day: no fetch at all.
        assert!(!tick(&d, t0 + day - 1, || panic!("fetched before a day")));
        // A day on, a failure: silent, the answer and its time stay.
        assert!(!tick(&d, t0 + day, || Err(anyhow!("offline"))));
        assert_eq!(status(&d).unwrap()["latest"], "1.21.0");
        assert_eq!(status(&d).unwrap()["checked_at"], t0);
        // So the next wake (an hour on) tries again, not a day later.
        let hour = 60 * 60 * 1000;
        let mut fetched = false;
        let again = || {
            fetched = true;
            canned()
        };
        // The same answer again: nothing changed.
        assert!(!tick(&d, t0 + day + hour, again));
        assert!(fetched, "a failure is retried at the next wake");
        assert_eq!(status(&d).unwrap()["checked_at"], t0 + day + hour);
        // That success waits a day.
        assert!(!tick(&d, t0 + 2 * day, || panic!("fetched before a day")));
    }

    #[test]
    fn the_channel_and_the_switch_are_respected() {
        let d = daemon();
        d.update_config(|c| c.update.check = false);
        assert!(!tick(&d, 1, || panic!("checked while off")));
        assert_eq!(status(&d).unwrap()["latest"], Value::Null);
        // A result from before it was turned off isn't shown either.
        d.db().kv_set(LATEST, "9.9.9").unwrap();
        assert_eq!(status(&d).unwrap()["latest"], Value::Null);

        let db = Db::open_in_memory().unwrap();
        assert!(record(&db, 1, canned(), true));
        assert_eq!(db.kv_get(LATEST).unwrap().as_deref(), Some("1.22.0-dev.1"));
        let db = Db::open_in_memory().unwrap();
        assert!(record(&db, 1, canned(), false));
        assert_eq!(db.kv_get(LATEST).unwrap().as_deref(), Some("1.21.0"));
    }
}
