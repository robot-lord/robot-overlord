//! How long a paired device stays paired. The user picks it on the host
//! when pairing (`rlord relay pair --expires`, the Devices screens);
//! there is no extending it: the device pairs again. Past it the web
//! plugin refuses the device as it does a revoked one
//! (`crates/web/src/remote/devices.rs`).

use crate::timefmt::rel_age_at;

const DAY: u64 = 86_400;

/// The Devices screens' choices: a label and the lifetime in seconds
/// (None: never expires, the default).
pub const CHOICES: &[(&str, Option<u64>)] = &[
    ("never", None),
    ("7 days", Some(7 * DAY)),
    ("1 month", Some(30 * DAY)),
    ("1 year", Some(365 * DAY)),
];

/// The longest lifetime taken (100 years); past it, ask for never.
pub const MAX: u64 = 100 * 365 * DAY;

/// A lifetime as `--expires` takes it: `never`, or a whole number and a
/// unit: `s`, `m` (minutes), `h`, `d`, `w` or `y` (365 days), as in
/// `12h`, `7d`, `30d`, `1y`. Seconds; None for never.
pub fn parse(s: &str) -> Result<Option<u64>, String> {
    let s = s.trim().to_ascii_lowercase();
    if s == "never" {
        return Ok(None);
    }
    let bad = || format!("{s:?} is not a lifetime (never, 12h, 7d, 30d, 1y)");
    let i = s.find(|c: char| !c.is_ascii_digit()).ok_or_else(bad)?;
    let (num, unit) = s.split_at(i);
    let n: u64 = num.parse().map_err(|_| bad())?;
    let unit = match unit {
        "s" => 1,
        "m" => 60,
        "h" => 3600,
        "d" => DAY,
        "w" => 7 * DAY,
        "y" => 365 * DAY,
        _ => return Err(bad()),
    };
    match n.checked_mul(unit) {
        Some(0) => Err("a lifetime must be above 0 (or never)".into()),
        Some(secs) if secs <= MAX => Ok(Some(secs)),
        _ => Err("a lifetime is at most 100 years: use never".into()),
    }
}

/// Whether a device whose lifetime ends at `expires_at` (Unix seconds)
/// has expired at `now` (Unix seconds).
pub fn expired(expires_at: Option<u64>, now: u64) -> bool {
    expires_at.is_some_and(|t| now >= t)
}

/// How a device's expiry reads in a list, at `now_ms`: "never expires",
/// "expires in 6d", "expired".
pub fn text(expires_at: Option<i64>, now_ms: i64) -> String {
    match expires_at {
        None => "never expires".into(),
        Some(t) if t * 1000 <= now_ms => "expired".into(),
        Some(t) => format!("expires in {}", rel_age_at(now_ms, t * 1000)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lifetimes_parse() {
        assert_eq!(parse("never"), Ok(None));
        assert_eq!(parse(" Never "), Ok(None));
        assert_eq!(parse("7d"), Ok(Some(7 * DAY)));
        assert_eq!(parse("30d"), Ok(Some(30 * DAY)));
        assert_eq!(parse("12h"), Ok(Some(12 * 3600)));
        assert_eq!(parse("90m"), Ok(Some(90 * 60)));
        assert_eq!(parse("45s"), Ok(Some(45)));
        assert_eq!(parse("2w"), Ok(Some(14 * DAY)));
        assert_eq!(parse("1y"), Ok(Some(365 * DAY)));
        assert_eq!(parse("100y"), Ok(Some(MAX)));
        for bad in [
            "",
            "7",
            "d",
            "7 days",
            "7x",
            "-1d",
            "1.5d",
            "0d",
            "101y",
            "99999999999999999999y",
        ] {
            assert!(parse(bad).is_err(), "{bad:?}");
        }
        // The screens' choices are what the flag would give.
        for (label, secs) in CHOICES {
            let flag = match *label {
                "never" => "never",
                "7 days" => "7d",
                "1 month" => "30d",
                _ => "1y",
            };
            assert_eq!(parse(flag), Ok(*secs), "{label}");
        }
    }

    #[test]
    fn expiry_reads_plainly() {
        let now = 1_800_000_000;
        assert!(!expired(None, u64::MAX));
        assert!(!expired(Some(now + 1), now));
        assert!(expired(Some(now), now));
        let ms = now as i64 * 1000;
        assert_eq!(text(None, ms), "never expires");
        assert_eq!(text(Some(now as i64 - 5), ms), "expired");
        assert_eq!(text(Some(now as i64), ms), "expired");
        assert_eq!(text(Some(now as i64 + 6 * DAY as i64), ms), "expires in 6d");
        assert_eq!(text(Some(now as i64 + 3 * 3600), ms), "expires in 3h");
    }
}
