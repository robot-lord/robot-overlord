//! List dividers: a dashed line in the session list where its rows get
//! older than a time, or (sorted by usage, context %) less full than a
//! percentage, and a plain one under the pinned sessions
//! (`[list.dividers]` in config.toml).
//!
//! The sorts by time have them (last message, last prompt, status change,
//! created): their rows run newest first (or oldest first, reversed), so
//! "24 hours ago" falls between two rows. So does the usage sort while the
//! Usage column shows context %: its rows run fullest first. Name has none.
//! This module is the plain logic: the breakpoints (`Threshold`,
//! `Percent`), the config section (`DividerConfig`), and where the lines go
//! in a sorted list (`place`, `place_pinned`, `with_pinned`). The TUI
//! draws them; the daemon's `list.dividers` saves them.

use serde::{Deserialize, Serialize};

use crate::db::SortMode;
use crate::usage::UsageMetric;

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

/// A breakpoint of the usage sort: how full the context window is, as
/// config.toml has it (`70%`). Only drawn while the Usage column shows
/// context %.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Percent(u8);

impl Percent {
    /// `70%`, also `70` or `70 %`: 1 to 99.
    pub fn parse(s: &str) -> Result<Percent, String> {
        let t = s.trim();
        let n = t.strip_suffix('%').unwrap_or(t).trim();
        let bad = || format!("\"{t}\" isn't a percentage: write it like 70%");
        let n: u8 = n.parse().map_err(|_| bad())?;
        if !(1..=99).contains(&n) {
            return Err(format!("\"{t}\": a percentage from 1% to 99%"));
        }
        Ok(Percent(n))
    }

    pub fn value(self) -> u8 {
        self.0
    }
}

impl std::fmt::Display for Percent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}%", self.0)
    }
}

impl TryFrom<String> for Percent {
    type Error = String;
    fn try_from(s: String) -> Result<Self, String> {
        Percent::parse(&s)
    }
}

impl From<Percent> for String {
    fn from(p: Percent) -> String {
        p.to_string()
    }
}

/// One line's breakpoint, whichever sort it is for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Breakpoint {
    /// A time back from now (the sorts by time).
    Age(Threshold),
    /// How full the context window is (the usage sort, context %).
    Full(Percent),
}

impl Breakpoint {
    /// `s` as a breakpoint of `sort`: a time for the sorts by time, a
    /// percentage for usage.
    pub fn parse_for(sort: SortMode, s: &str) -> Result<Breakpoint, String> {
        match sort {
            SortMode::Usage => Percent::parse(s).map(Breakpoint::Full),
            SortMode::Name => Err("the name sort has no dividers".into()),
            _ => Threshold::parse(s).map(Breakpoint::Age),
        }
    }

    /// The same line, however written (`1d` is `24h`).
    pub fn same(&self, other: &Breakpoint) -> bool {
        std::mem::discriminant(self) == std::mem::discriminant(other)
            && self.order() == other.order()
    }

    /// Smallest first: how far back, or how full.
    fn order(&self) -> i64 {
        match self {
            Breakpoint::Age(t) => t.millis(),
            Breakpoint::Full(p) => i64::from(p.0),
        }
    }
}

impl std::fmt::Display for Breakpoint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Breakpoint::Age(t) => t.fmt(f),
            Breakpoint::Full(p) => p.fmt(f),
        }
    }
}

/// Smallest first, one per value (`24h` and `1d` are the same line: the
/// first written stays).
pub fn normalize(list: &mut Vec<Breakpoint>) {
    let mut seen = std::collections::HashSet::new();
    list.retain(|b| seen.insert(b.order()));
    list.sort_by_key(Breakpoint::order);
}

/// `[list]`: how the session list looks beyond its columns.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ListConfig {
    pub dividers: DividerConfig,
}

/// `[list.dividers]`: the breakpoints of each sort that has them, the
/// pinned line, and a switch for all of them.
///
/// Each list is normalized as it loads (smallest first, one per value:
/// `24h` and `1d` are one line), as every save writes it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DividerConfig {
    pub enabled: bool,
    /// A plain line under the pinned sessions, in every sort.
    pub pinned: bool,
    /// Last message (the default sort).
    #[serde(deserialize_with = "normalized_ages")]
    pub activity: Vec<Threshold>,
    /// Last prompt.
    #[serde(deserialize_with = "normalized_ages")]
    pub user: Vec<Threshold>,
    /// Status change.
    #[serde(deserialize_with = "normalized_ages")]
    pub state: Vec<Threshold>,
    #[serde(deserialize_with = "normalized_ages")]
    pub created: Vec<Threshold>,
    /// The usage sort, while the Usage column shows context %.
    #[serde(deserialize_with = "normalized_fulls")]
    pub usage: Vec<Percent>,
}

/// A list of times as it loads, normalized (`normalize`).
fn normalized_ages<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<Threshold>, D::Error> {
    let mut v: Vec<Breakpoint> = Vec::<Threshold>::deserialize(d)?
        .into_iter()
        .map(Breakpoint::Age)
        .collect();
    normalize(&mut v);
    Ok(v.into_iter()
        .filter_map(|b| match b {
            Breakpoint::Age(t) => Some(t),
            Breakpoint::Full(_) => None,
        })
        .collect())
}

/// A list of percentages as it loads, normalized (`normalize`).
fn normalized_fulls<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<Percent>, D::Error> {
    let mut v: Vec<Breakpoint> = Vec::<Percent>::deserialize(d)?
        .into_iter()
        .map(Breakpoint::Full)
        .collect();
    normalize(&mut v);
    Ok(v.into_iter()
        .filter_map(|b| match b {
            Breakpoint::Full(p) => Some(p),
            Breakpoint::Age(_) => None,
        })
        .collect())
}

impl Default for DividerConfig {
    fn default() -> Self {
        let t = |s: &str| Threshold::parse(s).expect("valid");
        DividerConfig {
            enabled: true,
            pinned: true,
            activity: vec![t("24h"), t("1w")],
            user: vec![t("24h"), t("1w")],
            state: Vec::new(),
            created: Vec::new(),
            usage: Vec::new(),
        }
    }
}

/// Every sort with dividers, in the dialog's order: the sorts by time,
/// then usage (context % only).
pub const ROWS: [SortMode; 5] = [
    SortMode::Activity,
    SortMode::User,
    SortMode::State,
    SortMode::Created,
    SortMode::Usage,
];

/// The presets the dialog offers for usage, in order.
pub const PRESETS_FULL: [&str; 4] = ["50%", "70%", "80%", "90%"];

/// The dialog's presets for `sort`.
pub fn presets(sort: SortMode) -> &'static [&'static str] {
    match sort {
        SortMode::Usage => &PRESETS_FULL,
        _ => &PRESETS,
    }
}

/// Whether the list draws lines for `sort` with the Usage column on
/// `metric`: every sort with dividers, usage only while it shows context %.
pub fn shown_for(sort: SortMode, metric: UsageMetric) -> bool {
    match sort {
        SortMode::Name => false,
        SortMode::Usage => metric == UsageMetric::Context,
        _ => true,
    }
}

/// The config key of a sort's list (`activity`); None for a sort with no
/// dividers.
pub fn key(sort: SortMode) -> Option<&'static str> {
    match sort {
        SortMode::Activity => Some("activity"),
        SortMode::User => Some("user"),
        SortMode::State => Some("state"),
        SortMode::Created => Some("created"),
        SortMode::Usage => Some("usage"),
        SortMode::Name => None,
    }
}

impl DividerConfig {
    /// A sort's breakpoints as set (also while switched off); empty for
    /// name.
    pub fn points(&self, sort: SortMode) -> Vec<Breakpoint> {
        let ages = |v: &[Threshold]| v.iter().cloned().map(Breakpoint::Age).collect();
        match sort {
            SortMode::Activity => ages(&self.activity),
            SortMode::User => ages(&self.user),
            SortMode::State => ages(&self.state),
            SortMode::Created => ages(&self.created),
            SortMode::Usage => self.usage.iter().copied().map(Breakpoint::Full).collect(),
            SortMode::Name => Vec::new(),
        }
    }

    /// Set a sort's breakpoints (normalized). Refused for a sort without
    /// dividers, or a breakpoint of the wrong kind for it.
    pub fn set_points(&mut self, sort: SortMode, mut list: Vec<Breakpoint>) -> Result<(), String> {
        normalize(&mut list);
        let wrong = || format!("those breakpoints aren't for the {} sort", sort.title());
        let ages = || -> Result<Vec<Threshold>, String> {
            list.iter()
                .map(|b| match b {
                    Breakpoint::Age(t) => Ok(t.clone()),
                    Breakpoint::Full(_) => Err(wrong()),
                })
                .collect()
        };
        match sort {
            SortMode::Activity => self.activity = ages()?,
            SortMode::User => self.user = ages()?,
            SortMode::State => self.state = ages()?,
            SortMode::Created => self.created = ages()?,
            SortMode::Usage => {
                self.usage = list
                    .iter()
                    .map(|b| match b {
                        Breakpoint::Full(p) => Ok(*p),
                        Breakpoint::Age(_) => Err(wrong()),
                    })
                    .collect::<Result<_, _>>()?
            }
            SortMode::Name => return Err("the name sort has no dividers".into()),
        }
        Ok(())
    }

    /// What the list draws for `sort`: none while off, and for usage only
    /// while the Usage column shows context % (`metric`).
    pub fn active(&self, sort: SortMode, metric: UsageMetric) -> Vec<Breakpoint> {
        if !self.enabled || !shown_for(sort, metric) {
            return Vec::new();
        }
        self.points(sort)
    }

    /// Whether the list draws the pinned line: on, and dividers on.
    pub fn pinned_active(&self) -> bool {
        self.enabled && self.pinned
    }
}

/// One divider in a sorted list: drawn in the gap above row `before`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Placed {
    pub before: usize,
    /// The breakpoint its rows cross; None for the pinned line (dashes,
    /// no label).
    pub point: Option<Breakpoint>,
    /// The list runs the other way (oldest or least used first): the rows
    /// below are the newer or the fuller ones.
    pub reverse: bool,
}

impl Placed {
    /// What the line says about the rows below it; None for the pinned
    /// line, which says nothing.
    pub fn label(&self) -> Option<String> {
        Some(match self.point.as_ref()? {
            Breakpoint::Age(t) => format!(
                "{} than {}",
                if self.reverse { "newer" } else { "older" },
                t.words()
            ),
            Breakpoint::Full(p) if self.reverse => format!("over {p} full"),
            Breakpoint::Full(p) => format!("{p} full or less"),
        })
    }
}

/// Where `points`' dividers go in a sorted list. `values[i]` is row i's
/// value in the sort: its time (ms) for the sorts by time, its context %
/// for usage; None for a row that isn't part of the sort (the overlord's,
/// a pinned one, one with no value). Rows run newest (or fullest) first,
/// the other way with `reverse`.
///
/// A row is past a breakpoint when it is strictly older than the time
/// back from `now`, or at most that full: the side the rows reach second
/// in their natural order. Each line goes in the first gap where the
/// sorted rows cross its breakpoint, and only with rows on both sides. Two
/// lines in the same gap show as one: the one that says more about the
/// rows below it. In list order.
pub fn place(
    values: &[Option<i64>],
    now: i64,
    points: &[Breakpoint],
    reverse: bool,
) -> Vec<Placed> {
    let mut out: Vec<(Placed, i64)> = Vec::new();
    for b in points {
        // Past it: below `cut`. `rank`: how much a line says about the
        // rows past it (further back; less full).
        let (cut, rank) = match b {
            Breakpoint::Age(t) => (now - t.millis(), t.millis()),
            Breakpoint::Full(p) => (i64::from(p.0) + 1, -i64::from(p.0)),
        };
        let mut prev: Option<bool> = None;
        let mut at = None;
        for (i, v) in values.iter().enumerate() {
            let Some(v) = v else { continue };
            let past = *v < cut;
            if let Some(p) = prev {
                // Naturally the rows go not past → past; reversed, back.
                if p != past && past != reverse {
                    at = Some(i);
                    break;
                }
            }
            prev = Some(past);
        }
        let Some(before) = at else { continue };
        let placed = (
            Placed {
                before,
                point: Some(b.clone()),
                reverse,
            },
            rank,
        );
        match out.iter_mut().find(|p| p.0.before == before) {
            Some(p) => {
                if (placed.1 > p.1) != reverse {
                    *p = placed;
                }
            }
            None => out.push(placed),
        }
    }
    let mut out: Vec<Placed> = out.into_iter().map(|(p, _)| p).collect();
    out.sort_by_key(|p| p.before);
    out
}

/// Where the pinned line goes in a list: above its first unpinned row.
/// `pinned[i]` is whether row i is pinned; None for a row that is neither
/// (the overlord's). Only when the rows shown run pinned first, with at
/// least one row on each side: the daemon sorts them so in every sort,
/// and a subset of that order (a filter, a group) keeps it, but a list
/// where a pinned row comes after an unpinned one gets no line rather
/// than one that splits nothing.
pub fn place_pinned(pinned: &[Option<bool>]) -> Option<usize> {
    let mut first_unpinned = None;
    let mut any_pinned = false;
    for (i, p) in pinned.iter().enumerate() {
        match (p, first_unpinned) {
            (None, _) => {}
            (Some(true), None) => any_pinned = true,
            // A pinned row below an unpinned one: not pinned first.
            (Some(true), Some(_)) => return None,
            (Some(false), None) => first_unpinned = Some(i),
            (Some(false), Some(_)) => {}
        }
    }
    first_unpinned.filter(|_| any_pinned)
}

/// `placed` with the pinned line above row `pinned` (`place_pinned`), in
/// list order. A gap that already has a line keeps that one: it has a
/// label, and one line is enough to set the rows apart.
pub fn with_pinned(mut placed: Vec<Placed>, pinned: Option<usize>) -> Vec<Placed> {
    let Some(before) = pinned else {
        return placed;
    };
    if placed.iter().all(|p| p.before != before) {
        placed.push(Placed {
            before,
            point: None,
            reverse: false,
        });
        placed.sort_by_key(|p| p.before);
    }
    placed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(s: &str) -> Threshold {
        Threshold::parse(s).unwrap()
    }

    fn a(s: &str) -> Breakpoint {
        Breakpoint::Age(t(s))
    }

    fn f(s: &str) -> Breakpoint {
        Breakpoint::Full(Percent::parse(s).unwrap())
    }

    const H: i64 = 3_600_000;
    const NOW: i64 = 1_000 * H;

    /// Rows `hours` ago (None: not in the sort).
    fn ago(hours: &[Option<i64>]) -> Vec<Option<i64>> {
        hours.iter().map(|h| h.map(|h| NOW - h * H)).collect()
    }

    fn at(p: &[Placed]) -> Vec<(usize, String)> {
        p.iter()
            .map(|p| (p.before, p.label().unwrap_or_else(|| "pinned".into())))
            .collect()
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
    fn percentages_parse() {
        for (s, v) in [("70%", 70), ("70", 70), (" 5 % ", 5), ("99%", 99)] {
            assert_eq!(Percent::parse(s).unwrap().value(), v, "{s}");
        }
        assert_eq!(Percent::parse("70").unwrap().to_string(), "70%");
        for bad in ["", "0%", "100%", "-5%", "70.5%", "lots", "24h"] {
            assert!(Percent::parse(bad).is_err(), "{bad:?}");
        }
        // Each sort takes its own kind.
        assert_eq!(Breakpoint::parse_for(SortMode::Usage, "70%"), Ok(f("70%")));
        assert!(Breakpoint::parse_for(SortMode::Usage, "24h").is_err());
        assert!(Breakpoint::parse_for(SortMode::User, "70%").is_err());
        assert!(Breakpoint::parse_for(SortMode::Name, "24h").is_err());
    }

    #[test]
    fn normalize_sorts_and_drops_the_same_length() {
        let mut v = vec![a("1w"), a("24h"), a("1d"), a("4h"), a("7d")];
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
            at(&place(&rows, NOW, &[a("24h")], false)),
            [(2, "older than 24 hours".to_string())]
        );
        // Oldest first: the same gap, said for the newer rows below it.
        let rev = ago(&[Some(50), Some(30), Some(5), Some(1)]);
        assert_eq!(
            at(&place(&rev, NOW, &[a("24h")], true)),
            [(2, "newer than 24 hours".to_string())]
        );
    }

    #[test]
    fn no_divider_with_every_row_on_one_side() {
        let newer = ago(&[Some(1), Some(2), Some(3)]);
        assert!(place(&newer, NOW, &[a("24h")], false).is_empty());
        let older = ago(&[Some(30), Some(40)]);
        assert!(place(&older, NOW, &[a("24h")], false).is_empty());
        assert!(place(&[], NOW, &[a("24h")], false).is_empty());
        assert!(place(&ago(&[Some(1), Some(30)]), NOW, &[], false).is_empty());
        // One row: nothing to divide.
        assert!(place(&ago(&[Some(30)]), NOW, &[a("24h")], false).is_empty());
    }

    #[test]
    fn a_row_exactly_at_the_threshold_is_on_the_newer_side() {
        let rows = vec![Some(NOW - H), Some(NOW - 24 * H), Some(NOW - 24 * H - 1)];
        assert_eq!(at(&place(&rows, NOW, &[a("24h")], false))[0].0, 2);
        // Ties among rows: the line goes after the last of the newer.
        let rows = vec![Some(NOW - 24 * H), Some(NOW - 24 * H), Some(NOW - 25 * H)];
        assert_eq!(at(&place(&rows, NOW, &[a("24h")], false))[0].0, 2);
    }

    #[test]
    fn several_thresholds_each_get_a_line() {
        let rows = ago(&[Some(1), Some(30), Some(100), Some(200)]);
        assert_eq!(
            at(&place(&rows, NOW, &[a("24h"), a("3d")], false)),
            [
                (1, "older than 24 hours".to_string()),
                (2, "older than 3 days".to_string())
            ]
        );
        // In the same gap: one line, the one that says more about the
        // rows below.
        let rows = ago(&[Some(1), Some(200)]);
        assert_eq!(
            at(&place(&rows, NOW, &[a("24h"), a("1w")], false)),
            [(1, "older than 1 week".to_string())]
        );
        let rev = ago(&[Some(200), Some(1)]);
        assert_eq!(
            at(&place(&rev, NOW, &[a("1w"), a("24h")], true)),
            [(1, "newer than 24 hours".to_string())]
        );
    }

    #[test]
    fn rows_outside_the_sort_never_take_a_line() {
        // The overlord's row and a pinned one on top (None), a row with no
        // time in the middle: the line still goes above the first older
        // sorted row.
        let rows = ago(&[None, None, Some(1), None, Some(30)]);
        assert_eq!(at(&place(&rows, NOW, &[a("24h")], false))[0].0, 4);
        // Only pinned rows newer, the sorted rows all older: no line.
        let rows = ago(&[None, Some(30), Some(40)]);
        assert!(place(&rows, NOW, &[a("24h")], false).is_empty());
    }

    /// Usage, most used first: the line goes under the fullest, said for
    /// the rows below it; a row exactly at it is not over it.
    #[test]
    fn a_usage_line_splits_by_how_full() {
        let rows = vec![Some(95), Some(71), Some(70), Some(20), None];
        assert_eq!(
            at(&place(&rows, NOW, &[f("70%")], false)),
            [(2, "70% full or less".to_string())]
        );
        let rev = vec![Some(20), Some(70), Some(71), Some(95), None];
        assert_eq!(
            at(&place(&rev, NOW, &[f("70%")], true)),
            [(2, "over 70% full".to_string())]
        );
        // Two in one gap: the one that says more about the rows below.
        let rows = vec![Some(95), Some(20)];
        assert_eq!(
            at(&place(&rows, NOW, &[f("50%"), f("80%")], false)),
            [(1, "50% full or less".to_string())]
        );
        let rev = vec![Some(20), Some(95)];
        assert_eq!(
            at(&place(&rev, NOW, &[f("50%"), f("80%")], true)),
            [(1, "over 80% full".to_string())]
        );
        // All on one side: none.
        assert!(place(&[Some(10), Some(20)], NOW, &[f("70%")], false).is_empty());
    }

    /// The pinned line: above the first unpinned row, only with pinned
    /// rows above it; the overlord's row (None) counts as neither.
    #[test]
    fn the_pinned_line_goes_under_the_pinned_rows() {
        let (o, p, u) = (None, Some(true), Some(false));
        assert_eq!(place_pinned(&[o, p, p, u, u]), Some(3));
        assert_eq!(place_pinned(&[p, u]), Some(1));
        // No pinned rows (the overlord's isn't one), or nothing else.
        assert_eq!(place_pinned(&[o, u, u]), None);
        assert_eq!(place_pinned(&[o, p, p]), None);
        assert_eq!(place_pinned(&[p]), None);
        assert_eq!(place_pinned(&[o]), None);
        assert_eq!(place_pinned(&[]), None);
        // Filtered (or a group's rows): what is left keeps the order, so
        // the line goes where the shown rows change.
        let all = [o, p, p, p, u, u, u];
        let shown: Vec<Option<bool>> = [1, 3, 5].iter().map(|&i| all[i]).collect();
        assert_eq!(place_pinned(&shown), Some(2));
        let unpinned_only: Vec<Option<bool>> = [4, 6].iter().map(|&i| all[i]).collect();
        assert_eq!(place_pinned(&unpinned_only), None);
        // Not pinned first: no line rather than a misleading one.
        assert_eq!(place_pinned(&[p, u, p, u]), None);
        assert_eq!(place_pinned(&[u, p]), None);
    }

    /// With the age lines: in list order; in a gap that has one already,
    /// that one stays (it has a label) and no second line is drawn.
    #[test]
    fn the_pinned_line_gives_way_in_a_shared_gap() {
        let rows = ago(&[None, None, Some(1), Some(30)]);
        let placed = place(&rows, NOW, &[a("24h")], false);
        assert_eq!(
            at(&with_pinned(placed.clone(), Some(2))),
            [
                (2, "pinned".to_string()),
                (3, "older than 24 hours".to_string())
            ]
        );
        assert_eq!(with_pinned(placed.clone(), None), placed);
        // The same gap: the age line only.
        let shared = with_pinned(placed.clone(), Some(3));
        assert_eq!(at(&shared), [(3, "older than 24 hours".to_string())]);
        assert!(shared[0].point.is_some());
        // Alone: no label.
        let only = with_pinned(Vec::new(), Some(1));
        assert_eq!(only.len(), 1);
        assert_eq!(only[0].label(), None);
        // `place` itself never puts an age line in the pinned gap: the
        // rows above it (pinned, the overlord's) are outside the sort.
        let rows = ago(&[None, None, Some(30), Some(40)]);
        assert!(place(&rows, NOW, &[a("24h")], false).is_empty());
    }

    #[test]
    fn the_config_section_round_trips_as_written() {
        let c: DividerConfig =
            toml::from_str("activity = [\"24h\", \"1w\"]\nuser = [\"4h\"]\nusage = [\"70%\"]\n")
                .unwrap();
        assert!(c.enabled);
        assert_eq!(c.points(SortMode::Activity), [a("24h"), a("1w")]);
        assert_eq!(c.points(SortMode::User), [a("4h")]);
        assert_eq!(c.points(SortMode::Usage), [f("70%")]);
        assert!(c.points(SortMode::Name).is_empty());
        let back = toml::to_string(&c).unwrap();
        assert!(back.contains("activity = [\"24h\", \"1w\"]"), "{back}");
        assert!(back.contains("usage = [\"70%\"]"), "{back}");
        // Normalized as it loads: sorted, one per value.
        let n: DividerConfig = toml::from_str(
            "activity = [\"1w\", \"24h\", \"1d\"]\nusage = [\"80%\", \"70\", \"70%\"]\n",
        )
        .unwrap();
        assert_eq!(n.activity, [t("24h"), t("1w")]);
        assert_eq!(n.points(SortMode::Usage), [f("70%"), f("80%")]);
        let err = toml::from_str::<DividerConfig>("activity = [\"soon\"]").unwrap_err();
        assert!(err.to_string().contains("isn't a time"), "{err}");
        assert!(toml::from_str::<DividerConfig>("usage = [\"24h\"]").is_err());
        // The defaults: 24 hours and 1 week on last message and last
        // prompt; none for usage.
        let d = DividerConfig::default();
        for m in [SortMode::Activity, SortMode::User] {
            assert_eq!(d.points(m), [a("24h"), a("1w")], "{m:?}");
        }
        assert!(d.points(SortMode::Usage).is_empty());
        // Usage lines only while the column shows context %.
        let mut c = c;
        assert_eq!(c.active(SortMode::Usage, UsageMetric::Context), [f("70%")]);
        assert!(c.active(SortMode::Usage, UsageMetric::Turns).is_empty());
        assert!(c.active(SortMode::Usage, UsageMetric::Tokens).is_empty());
        // Off: none anywhere (the values kept).
        c.enabled = false;
        assert!(c
            .active(SortMode::Activity, UsageMetric::Context)
            .is_empty());
        assert_eq!(c.points(SortMode::Activity).len(), 2);
        // The pinned line: on by default, off with the switch too.
        assert!(c.pinned);
        let off: DividerConfig = toml::from_str("pinned = false\n").unwrap();
        assert!(!off.pinned && !off.pinned_active());
        assert_eq!(off.points(SortMode::Activity), [a("24h"), a("1w")]);
        let back = toml::to_string(&off).unwrap();
        assert!(back.contains("pinned = false"), "{back}");
        assert_eq!(toml::from_str::<DividerConfig>(&back).unwrap(), off);
        assert!(DividerConfig::default().pinned_active());
        assert!(!c.pinned_active(), "dividers off: no pinned line either");
        // A list of the wrong kind is refused.
        assert!(c.set_points(SortMode::Usage, vec![a("1h")]).is_err());
        assert!(c.set_points(SortMode::State, vec![f("50%")]).is_err());
        assert!(c.set_points(SortMode::Name, vec![]).is_err());
        assert!(a("1d").same(&a("24h")) && !a("1d").same(&a("1w")));
        assert!(!f("1%").same(&a("1m")), "another kind");
        assert!(!shown_for(SortMode::Name, UsageMetric::Context));
        assert!(shown_for(SortMode::Created, UsageMetric::Turns));
        c.set_points(SortMode::State, vec![a("1w"), a("1h")])
            .unwrap();
        assert_eq!(c.state, [t("1h"), t("1w")]);
    }
}
