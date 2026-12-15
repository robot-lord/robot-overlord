//! List dividers: a dashed line in the session list where its rows get
//! older than a time (`[list.dividers]` in config.toml).
//!
//! Only the time sorts have them (last message, last prompt, status change,
//! created): their rows run newest first (or oldest first, reversed), so
//! "24 hours ago" falls between two rows. This module is the plain logic:
//! the durations (`Threshold`), the config section (`DividerConfig`), and
//! where the lines go in a sorted list (`place`). The TUI draws them; the
//! daemon's `list.dividers` saves them.

use serde::{Deserialize, Serialize};

use crate::db::SortMode;

/// One breakpoint: a duration back from now, as the user wrote it in the
/// short form (`30m`, `4h`, `24h`, `3d`, `1w`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Threshold {
    n: u32,
    unit: Unit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Unit {
    Minute,
    Hour,
    Day,
    Week,
}

impl Unit {
    fn secs(self) -> u64 {
        match self {
            Unit::Minute => 60,
            Unit::Hour => 3600,
            Unit::Day => 86_400,
            Unit::Week => 7 * 86_400,
        }
    }
    fn short(self) -> &'static str {
        match self {
            Unit::Minute => "m",
            Unit::Hour => "h",
            Unit::Day => "d",
            Unit::Week => "w",
        }
    }
    fn word(self) -> &'static str {
        match self {
            Unit::Minute => "minute",
            Unit::Hour => "hour",
            Unit::Day => "day",
            Unit::Week => "week",
        }
    }
}

/// The longest breakpoint: ten years back (anything further is no line).
const MAX_SECS: u64 = 520 * 7 * 86_400;

/// The ones the settings dialog offers, in order.
pub const PRESETS: [&str; 5] = ["1h", "4h", "24h", "3d", "1w"];

impl Threshold {
    /// `30m`, `4h`, `24h`, `3d`, `1w`; also `90 min`, `2 hours`, `3 days`,
    /// `1 week` (any case, spaces allowed). Never a bare number: its unit
    /// would be a guess.
    pub fn parse(s: &str) -> Result<Threshold, String> {
        let t = s.trim().to_ascii_lowercase();
        let digits: String = t.chars().take_while(char::is_ascii_digit).collect();
        let rest = t[digits.len()..].trim();
        let bad = || {
            format!(
                "\"{}\" isn't a time: write it like 30m, 4h, 24h, 3d or 1w",
                s.trim()
            )
        };
        if digits.is_empty() {
            return Err(bad());
        }
        let unit = match rest {
            "m" | "min" | "mins" | "minute" | "minutes" => Unit::Minute,
            "h" | "hr" | "hrs" | "hour" | "hours" => Unit::Hour,
            "d" | "day" | "days" => Unit::Day,
            "w" | "wk" | "wks" | "week" | "weeks" => Unit::Week,
            _ => return Err(bad()),
        };
        let n: u32 = digits.parse().map_err(|_| bad())?;
        if n == 0 {
            return Err("a divider needs a time above zero".into());
        }
        if u64::from(n) * unit.secs() > MAX_SECS {
            return Err(format!(
                "\"{}\" is too far back (ten years at most)",
                s.trim()
            ));
        }
        Ok(Threshold { n, unit })
    }

    /// How far back, in milliseconds.
    pub fn millis(&self) -> i64 {
        (u64::from(self.n) * self.unit.secs() * 1000) as i64
    }

    /// In words for the line: `24 hours`, `1 week`.
    pub fn words(&self) -> String {
        let s = if self.n == 1 { "" } else { "s" };
        format!("{} {}{s}", self.n, self.unit.word())
    }
}

impl std::fmt::Display for Threshold {
    /// The short form, as config.toml has it: `24h`.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}{}", self.n, self.unit.short())
    }
}

impl TryFrom<String> for Threshold {
    type Error = String;
    fn try_from(s: String) -> Result<Self, String> {
        Threshold::parse(&s)
    }
}

impl From<Threshold> for String {
    fn from(t: Threshold) -> String {
        t.to_string()
    }
}

/// Shortest first, one per length (`24h` and `1d` are the same line: the
/// first written stays).
pub fn normalize(list: &mut Vec<Threshold>) {
    let mut seen = std::collections::HashSet::new();
    list.retain(|t| seen.insert(t.millis()));
    list.sort_by_key(Threshold::millis);
}

/// `[list]`: how the session list looks beyond its columns.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ListConfig {
    pub dividers: DividerConfig,
}

/// `[list.dividers]`: the breakpoints of each time sort, and a switch for
/// all of them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DividerConfig {
    pub enabled: bool,
    /// Last message (the default sort).
    pub activity: Vec<Threshold>,
    /// Last prompt.
    pub user: Vec<Threshold>,
    /// Status change.
    pub state: Vec<Threshold>,
    pub created: Vec<Threshold>,
}

impl Default for DividerConfig {
    fn default() -> Self {
        DividerConfig {
            enabled: true,
            activity: vec![Threshold::parse("24h").expect("valid")],
            user: Vec::new(),
            state: Vec::new(),
            created: Vec::new(),
        }
    }
}

/// The time sorts, in the order the dialog lists them.
pub const SORTS: [SortMode; 4] = [
    SortMode::Activity,
    SortMode::User,
    SortMode::State,
    SortMode::Created,
];

/// The config key of a time sort's list (`activity`); None for a sort
/// with no dividers.
pub fn key(sort: SortMode) -> Option<&'static str> {
    match sort {
        SortMode::Activity => Some("activity"),
        SortMode::User => Some("user"),
        SortMode::State => Some("state"),
        SortMode::Created => Some("created"),
        SortMode::Name | SortMode::Usage => None,
    }
}

impl DividerConfig {
    /// A time sort's breakpoints as set (also while switched off); empty
    /// for the others.
    pub fn of(&self, sort: SortMode) -> &[Threshold] {
        match sort {
            SortMode::Activity => &self.activity,
            SortMode::User => &self.user,
            SortMode::State => &self.state,
            SortMode::Created => &self.created,
            SortMode::Name | SortMode::Usage => &[],
        }
    }

    /// Where `sort`'s list is kept; None for a sort with no dividers.
    pub fn of_mut(&mut self, sort: SortMode) -> Option<&mut Vec<Threshold>> {
        match sort {
            SortMode::Activity => Some(&mut self.activity),
            SortMode::User => Some(&mut self.user),
            SortMode::State => Some(&mut self.state),
            SortMode::Created => Some(&mut self.created),
            SortMode::Name | SortMode::Usage => None,
        }
    }

    /// What the list draws for `sort`: its breakpoints, none while off.
    pub fn active(&self, sort: SortMode) -> &[Threshold] {
        if self.enabled {
            self.of(sort)
        } else {
            &[]
        }
    }
}

/// One divider in a sorted list: drawn in the gap above row `before`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Placed {
    pub before: usize,
    pub threshold: Threshold,
    /// The list runs oldest first: the rows below are the newer ones.
    pub reverse: bool,
}

impl Placed {
    /// What the line says about the rows below it.
    pub fn label(&self) -> String {
        format!(
            "{} than {}",
            if self.reverse { "newer" } else { "older" },
            self.threshold.words()
        )
    }
}

/// Where `thresholds`' dividers go in a list sorted by time. `times[i]` is
/// row i's time in the sort (ms), None for a row that isn't part of the
/// sort (the overlord's, a pinned one, one with no time). Rows run newest
/// first, or oldest first with `reverse`. A row is older than a threshold
/// when it is strictly further back than `now - threshold`.
///
/// Each threshold's line goes in the first gap where the sorted rows cross
/// it, and only when there are rows on both sides. Two lines in the same
/// gap show as one: the one that says more about the rows below it (the
/// longer newest first, the shorter oldest first). In list order.
pub fn place(
    times: &[Option<i64>],
    now: i64,
    thresholds: &[Threshold],
    reverse: bool,
) -> Vec<Placed> {
    let mut out: Vec<Placed> = Vec::new();
    for t in thresholds {
        let older = |ms: i64| now - ms > t.millis();
        // The previous sorted row, and which side of the line it was on.
        let mut prev: Option<bool> = None;
        let mut at = None;
        for (i, time) in times.iter().enumerate() {
            let Some(ms) = time else { continue };
            let side = older(*ms);
            if let Some(p) = prev {
                // Newest first the rows go newer → older; reversed, older
                // → newer.
                if p != side && side != reverse {
                    at = Some(i);
                    break;
                }
            }
            prev = Some(side);
        }
        let Some(before) = at else { continue };
        let placed = Placed {
            before,
            threshold: t.clone(),
            reverse,
        };
        match out.iter_mut().find(|p| p.before == before) {
            Some(p) => {
                let longer = placed.threshold.millis() > p.threshold.millis();
                if longer != reverse {
                    *p = placed;
                }
            }
            None => out.push(placed),
        }
    }
    out.sort_by_key(|p| p.before);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(s: &str) -> Threshold {
        Threshold::parse(s).unwrap()
    }

    const H: i64 = 3_600_000;
    const NOW: i64 = 1_000 * H;

    /// Rows `hours` ago (None: not in the sort).
    fn ago(hours: &[Option<i64>]) -> Vec<Option<i64>> {
        hours.iter().map(|h| h.map(|h| NOW - h * H)).collect()
    }

    fn at(p: &[Placed]) -> Vec<(usize, String)> {
        p.iter().map(|p| (p.before, p.label())).collect()
    }

    #[test]
    fn durations_parse_in_short_and_long_forms() {
        for (s, short, ms) in [
            ("30m", "30m", 30 * 60_000),
            ("4h", "4h", 4 * H),
            ("24h", "24h", 24 * H),
            ("3d", "3d", 72 * H),
            ("1w", "1w", 168 * H),
            (" 90 MIN ", "90m", 90 * 60_000),
            ("2 hours", "2h", 2 * H),
            ("1 day", "1d", 24 * H),
            ("2weeks", "2w", 336 * H),
        ] {
            let th = t(s);
            assert_eq!(th.to_string(), short, "{s}");
            assert_eq!(th.millis(), ms, "{s}");
        }
        assert_eq!(t("1w").words(), "1 week");
        assert_eq!(t("24h").words(), "24 hours");
        for bad in ["", "24", "h", "0h", "3y", "-1h", "1.5h", "4 h x", "99999w"] {
            assert!(Threshold::parse(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn normalize_sorts_and_drops_the_same_length() {
        let mut v = vec![t("1w"), t("24h"), t("1d"), t("4h"), t("7d")];
        normalize(&mut v);
        assert_eq!(
            v.iter().map(ToString::to_string).collect::<Vec<_>>(),
            ["4h", "24h", "1w"]
        );
    }

    #[test]
    fn a_divider_goes_where_the_rows_cross_it() {
        let rows = ago(&[Some(1), Some(5), Some(30), Some(50)]);
        assert_eq!(
            at(&place(&rows, NOW, &[t("24h")], false)),
            [(2, "older than 24 hours".to_string())]
        );
        // Oldest first: the same gap, said for the newer rows below it.
        let rev = ago(&[Some(50), Some(30), Some(5), Some(1)]);
        assert_eq!(
            at(&place(&rev, NOW, &[t("24h")], true)),
            [(2, "newer than 24 hours".to_string())]
        );
    }

    #[test]
    fn no_divider_with_every_row_on_one_side() {
        let newer = ago(&[Some(1), Some(2), Some(3)]);
        assert!(place(&newer, NOW, &[t("24h")], false).is_empty());
        let older = ago(&[Some(30), Some(40)]);
        assert!(place(&older, NOW, &[t("24h")], false).is_empty());
        assert!(place(&[], NOW, &[t("24h")], false).is_empty());
        assert!(place(&ago(&[Some(1), Some(30)]), NOW, &[], false).is_empty());
        // One row: nothing to divide.
        assert!(place(&ago(&[Some(30)]), NOW, &[t("24h")], false).is_empty());
    }

    #[test]
    fn a_row_exactly_at_the_threshold_is_on_the_newer_side() {
        let rows = vec![Some(NOW - H), Some(NOW - 24 * H), Some(NOW - 24 * H - 1)];
        assert_eq!(at(&place(&rows, NOW, &[t("24h")], false))[0].0, 2);
        // Ties among rows: the line goes after the last of the newer.
        let rows = vec![Some(NOW - 24 * H), Some(NOW - 24 * H), Some(NOW - 25 * H)];
        assert_eq!(at(&place(&rows, NOW, &[t("24h")], false))[0].0, 2);
    }

    #[test]
    fn several_thresholds_each_get_a_line() {
        let rows = ago(&[Some(1), Some(30), Some(100), Some(200)]);
        assert_eq!(
            at(&place(&rows, NOW, &[t("24h"), t("3d")], false)),
            [
                (1, "older than 24 hours".to_string()),
                (2, "older than 3 days".to_string())
            ]
        );
        // In the same gap: one line, the one that says more about the
        // rows below.
        let rows = ago(&[Some(1), Some(200)]);
        assert_eq!(
            at(&place(&rows, NOW, &[t("24h"), t("1w")], false)),
            [(1, "older than 1 week".to_string())]
        );
        let rev = ago(&[Some(200), Some(1)]);
        assert_eq!(
            at(&place(&rev, NOW, &[t("1w"), t("24h")], true)),
            [(1, "newer than 24 hours".to_string())]
        );
    }

    #[test]
    fn rows_outside_the_sort_never_take_a_line() {
        // The overlord's row and a pinned one on top (None), a row with no
        // time in the middle: the line still goes above the first older
        // sorted row.
        let rows = ago(&[None, None, Some(1), None, Some(30)]);
        assert_eq!(at(&place(&rows, NOW, &[t("24h")], false))[0].0, 4);
        // Only pinned rows newer, the sorted rows all older: no line.
        let rows = ago(&[None, Some(30), Some(40)]);
        assert!(place(&rows, NOW, &[t("24h")], false).is_empty());
    }

    #[test]
    fn the_config_section_round_trips_as_written() {
        let c: DividerConfig =
            toml::from_str("activity = [\"24h\", \"1w\"]\nuser = [\"4h\"]\n").unwrap();
        assert!(c.enabled);
        assert_eq!(c.of(SortMode::Activity), [t("24h"), t("1w")]);
        assert_eq!(c.of(SortMode::User), [t("4h")]);
        assert!(c.of(SortMode::Name).is_empty());
        let back = toml::to_string(&c).unwrap();
        assert!(back.contains("activity = [\"24h\", \"1w\"]"), "{back}");
        let err = toml::from_str::<DividerConfig>("activity = [\"soon\"]").unwrap_err();
        assert!(err.to_string().contains("isn't a time"), "{err}");
        let off = DividerConfig {
            enabled: false,
            ..Default::default()
        };
        assert!(off.active(SortMode::Activity).is_empty());
        assert_eq!(off.of(SortMode::Activity), [t("24h")]);
    }
}
