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
use rlord_core::releases::{self, Install, Release};
use rlord_core::types::now_ms;

use crate::Daemon;

/// When the last check that worked was made (ms).
pub const LAST_AT: &str = "update_check:last_at";
/// The newest release it found (`1.2.3`); none when it found none.
pub const LATEST: &str = "update_check:latest";
/// The channel it looked on (`stable`, or `dev` with dev builds): another
/// one makes `LATEST` stale and a check due.
pub const CHANNEL: &str = "update_check:channel";
/// Between looks at whether a check is due.
const WAKE: Duration = Duration::from_secs(60 * 60);

pub fn start(d: &Arc<Daemon>) {
    let d = Arc::downgrade(d);
    // The daemon's own install decides whether dev builds count.
    let install = Install::own();
    std::thread::spawn(move || loop {
        let Some(d) = d.upgrade() else { return };
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            tick(&d, now_ms(), install, releases::fetch)
        }));
        match r {
            Ok(Ok(true)) => d.notify_update(),
            Ok(Ok(false)) => {}
            Ok(Err(e)) => tracing::debug!(error = %e, "the update check"),
            Err(_) => tracing::warn!("the update check panicked"),
        }
        drop(d);
        std::thread::sleep(WAKE);
    });
}

/// The channel as the check sees it: `dev` only when dev builds count
/// for this install (`releases::dev_builds`).
fn channel(d: &Daemon, install: Install) -> &'static str {
    if releases::dev_builds(&d.config().update.channel, install) {
        "dev"
    } else {
        "stable"
    }
}

/// One look: when the check is on and due (a day since the last that
/// worked, or another channel), fetch (no lock held) and keep the answer.
/// Whether the newest release known changed. A DB error skips the look.
fn tick(
    d: &Daemon,
    now: i64,
    install: Install,
    fetch: impl FnOnce() -> Result<Vec<Release>>,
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
    let db = d.db();
    record(&db, now, found, chan)
}

/// Keep a check's result when it worked: its time, its channel, and the
/// newest release (or none). A failure keeps nothing (tried again next
/// wake). Whether the newest release changed.
fn record(db: &Db, now: i64, found: Result<Vec<Release>>, chan: &str) -> Result<bool> {
    let newest = match found {
        Ok(list) => releases::newest(&list, chan == "dev"),
        Err(e) => {
            tracing::debug!(error = %e, "checking for a new rlord release");
            return Ok(false);
        }
    };
    let before = db.kv_get(LATEST)?;
    db.atomically(|| {
        db.kv_set(LAST_AT, &now.to_string())?;
        db.kv_set(CHANNEL, chan)?;
        match &newest {
            Some(v) => db.kv_set(LATEST, v),
            None => db.kv_delete(LATEST),
        }
    })?;
    Ok(before != newest)
}

/// `update.status`: the newest release the last check found (null when
/// none, the check is off, or it was on another channel) and when that
/// check ran.
pub fn status(d: &Daemon) -> Result<Value> {
    status_for(d, Install::own())
}

fn status_for(d: &Daemon, install: Install) -> Result<Value> {
    if !d.config().update.check {
        return Ok(json!({"latest": null, "checked_at": null}));
    }
    let chan = channel(d, install);
    let db = d.db();
    if db.kv_get(CHANNEL)?.as_deref() != Some(chan) {
        return Ok(json!({"latest": null, "checked_at": null}));
    }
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

    fn status(d: &Daemon) -> Result<Value> {
        status_for(d, Install::Script)
    }

    fn tick(d: &Daemon, now: i64, fetch: impl FnOnce() -> Result<Vec<Release>>) -> bool {
        super::tick(d, now, Install::Script, fetch).unwrap()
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
    fn the_switch_is_respected() {
        let d = daemon();
        d.update_config(|c| c.update.check = false);
        assert!(!tick(&d, 1, || panic!("checked while off")));
        assert_eq!(status(&d).unwrap()["latest"], Value::Null);
        // A result from before it was turned off isn't shown either.
        d.db().kv_set(CHANNEL, "stable").unwrap();
        d.db().kv_set(LATEST, "9.9.9").unwrap();
        assert_eq!(status(&d).unwrap()["latest"], Value::Null);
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
        let none = releases::parse_gh(r#"[{"tagName":"v1.23.0-dev.1","isPrerelease":true}]"#);
        assert!(record(&db, 2, none, "stable").unwrap());
        assert_eq!(db.kv_get(LATEST).unwrap(), None);
        assert_eq!(db.kv_get(LAST_AT).unwrap().as_deref(), Some("2"));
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
}
