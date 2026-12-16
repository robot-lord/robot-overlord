//! The look of rlord's own agent session bar (no tmux profile, or
//! `[tmux] profile = "keys"`), as plain data and format strings; `tmux.rs`
//! puts them on a session (`set_hint_bar`).
//!
//! Left to right: the agent's marker in its colour, the session's name in a
//! chip, its status (glyph and label, coloured as in the list); on the
//! right rlord's keys as chips (`⌥d` list, `⌥o` overlord). One of three
//! tints (`[tmux] bar_tint`), each with a dark and a light variant.
//!
//! How it follows the terminal: one server option, `@rlord-theme` (`dark`
//! or `light`; unset when rlord can't tell), set by rlord's theme hooks and
//! its startup pick (`tmux::theme_hooks`). Each session carries its own
//! rendering for both themes and for the plain bar as session options;
//! `status-style`, `status-left` and `status-right` pick one with a
//! `#{?…}` on `@rlord-theme`. The daemon keeps two more session options
//! current: `@rlord-name` (the session's display name) and `@rlord-status`
//! (`status_value`, its own `#{?…}` per theme).
//!
//! Colours are lowercase hex: tmux reads `#D` and `#F` in a format as the
//! pane id and window flags.

use std::sync::LazyLock;

use crate::config::BarTint;
use crate::types::Status;

/// Server option: `dark` or `light`, the terminal's background as last
/// reported (or picked at start); unset when it can't be told.
pub const THEME_OPT: &str = "@rlord-theme";

/// One variant of a tint: (band background, band text, key chip
/// background, name chip background, strong text).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Shades {
    pub band_bg: &'static str,
    pub band_fg: &'static str,
    pub key_bg: &'static str,
    pub name_bg: &'static str,
    pub strong: &'static str,
}

/// A tint of the bar, for a dark and a light terminal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tint {
    pub name: &'static str,
    pub dark: Shades,
    pub light: Shades,
}

const fn shades(c: [&'static str; 5]) -> Shades {
    Shades {
        band_bg: c[0],
        band_fg: c[1],
        key_bg: c[2],
        name_bg: c[3],
        strong: c[4],
    }
}

/// The tints, iris first (the fallback).
pub const TINTS: [Tint; 3] = [
    Tint {
        name: "iris",
        dark: shades(["#262338", "#a9a3c8", "#363150", "#4a3f7e", "#efeaff"]),
        light: shades(["#ebe7f7", "#5e587c", "#d9d1f1", "#c9bbf2", "#221c3a"]),
    },
    Tint {
        name: "teal",
        dark: shades(["#1d2d30", "#93b5b3", "#2b4346", "#2f5a5c", "#e4f5f3"]),
        light: shades(["#dff0ee", "#4b6a69", "#c6e3e0", "#a9d7d2", "#10302f"]),
    },
    Tint {
        name: "slate",
        dark: shades(["#212a3a", "#9caac6", "#303d57", "#34507e", "#e8eefc"]),
        light: shades(["#e3e9f6", "#55617a", "#cfd9ee", "#b7caed", "#16203a"]),
    },
];

/// The tint a session gets: the configured one, or with `mix` one picked
/// from its id (a fixed hash: the same tint on every start, nothing
/// stored).
pub fn pick(setting: BarTint, session_id: &str) -> &'static Tint {
    match setting {
        BarTint::Iris => &TINTS[0],
        BarTint::Teal => &TINTS[1],
        BarTint::Slate => &TINTS[2],
        BarTint::Mix => &TINTS[crate::themes::stable_hash(session_id) as usize % TINTS.len()],
    }
}

/// One of rlord's keys on the bar: how the key reads (`⌥d`), what it does
/// (`list`), and the status-line range a click on it fires
/// (`tmux::hint_range`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hint {
    pub key: String,
    pub what: &'static str,
    pub range: Option<&'static str>,
}

/// The hints as the user's own bar shows them with the whole profile on
/// (`⌥d list · ⌥o overlord`, each a click range).
pub fn inline_hints(hints: &[Hint]) -> String {
    hints
        .iter()
        .map(|h| ranged(h, &format!("{} {}", h.key, h.what)))
        .collect::<Vec<_>>()
        .join(" · ")
}

fn ranged(h: &Hint, body: &str) -> String {
    match h.range {
        Some(r) => format!("#[range=user|{r}]{body}#[norange]"),
        None => body.to_string(),
    }
}

const IS_DARK: &str = "#{==:#{@rlord-theme},dark}";
const IS_LIGHT: &str = "#{==:#{@rlord-theme},light}";

/// `dark`, `light` or `plain` by `@rlord-theme`. Each must be free of
/// unescaped commas (an option reference, a colour).
fn by_theme(dark: &str, light: &str, plain: &str) -> String {
    format!("#{{?{IS_DARK},{dark},#{{?{IS_LIGHT},{light},{plain}}}}}")
}

/// The bar's own options' formats: each reads the session's rendering for
/// the theme in force (plain: no band, `colour245` text).
pub static STATUS_STYLE: LazyLock<String> = LazyLock::new(|| {
    by_theme(
        "#{@rlord-band-dark}",
        "#{@rlord-band-light}",
        "bg=default#,fg=colour245",
    )
});
pub static STATUS_LEFT: LazyLock<String> = LazyLock::new(|| {
    by_theme(
        "#{E:@rlord-left-dark}",
        "#{E:@rlord-left-light}",
        "#{E:@rlord-left-plain}",
    )
});
pub static STATUS_RIGHT: LazyLock<String> = LazyLock::new(|| {
    // Led by who holds the session, while another screen does.
    let keys = by_theme(
        "#{E:@rlord-right-dark}",
        "#{E:@rlord-right-light}",
        "#{E:@rlord-right-plain}",
    );
    format!("{}{keys}", crate::tmux::HELD_HINT)
});

/// The session's display name (`@rlord-name`), clipped.
const NAME: &str = "#{=/32/…:@rlord-name}";
/// Its status (`@rlord-status`, `status_value`).
const STATUS: &str = "#{E:@rlord-status}";

/// Session options the daemon keeps current.
pub const NAME_OPT: &str = "@rlord-name";
pub const STATUS_OPT: &str = "@rlord-status";

/// The name as `@rlord-name` holds it: `#` doubled, so the status line
/// draws it as text, never a style.
pub fn name_value(name: &str) -> String {
    name.replace('#', "##")
}

/// A status's colour on a dark band, a light band, and the plain bar
/// (where the background is unknown: a mid tone). The list's hues
/// (`tui::theme::status_parts`): green, yellow, cyan, red, purple, faint;
/// and the accent for background work.
fn status_colours(shown: &str) -> (&'static str, &'static str, &'static str) {
    match shown {
        "working" => ("#8ad48e", "#2b7a30", "colour71"),
        "waiting_input" | "limited" => ("#f0c65a", "#966800", "colour178"),
        "idle" => ("#6fd6d0", "#0f7f86", "colour37"),
        "error" => ("#f07a7a", "#b3261e", "colour167"),
        "starting" => ("#b8a2f7", "#7440b8", "colour98"),
        "background" => ("#7ab4f5", "#1f5fb5", "colour68"),
        _ => ("#8a8d99", "#7a7d88", "colour244"),
    }
}

/// `@rlord-status`: a session's status as the bar shows it (`○ your turn`
/// in its colour for the theme in force). `shown`: the status the list
/// shows (`shown_status`: a stored status, or `background` with
/// `background` tasks still running, or `limited`).
pub fn status_value(shown: &str, background: u64) -> String {
    let text = match shown {
        "background" => format!(
            "◔ waiting on {background} background task{}",
            if background == 1 { "" } else { "s" }
        ),
        "limited" => "◷ usage limit".to_string(),
        st => match Status::of(st) {
            Some(s) => format!("{} {}", s.glyph(), s.label()),
            None => st.replace('#', "##"),
        },
    };
    let (d, l, p) = status_colours(shown);
    format!("#[fg={}]{text}", by_theme(d, l, p))
}

/// The agent's marker, each piece in its colour (`None`: `strong`).
fn marker(agent: &str, colour: impl Fn(Option<(u8, u8, u8)>) -> String) -> String {
    let Some(tool) = crate::agents::install::tool(agent) else {
        return String::new();
    };
    let pieces: String = tool
        .marker
        .iter()
        .map(|(text, rgb)| format!("#[fg={}]{text}", colour(*rgb)))
        .collect();
    format!(" {pieces}")
}

/// The left side for one variant: marker, name chip, status.
fn left(agent: &str, sh: &Shades, dark: bool) -> String {
    let tool = crate::agents::install::tool(agent);
    let ac = tool.map_or(sh.strong, |t| {
        if dark {
            t.bar_colour.0
        } else {
            t.bar_colour.1
        }
    });
    let m = marker(agent, |rgb| {
        if rgb.is_some() { ac } else { sh.strong }.to_string()
    });
    format!(
        "{m} #[bg={nb},fg={st},bold] {NAME} #[bg={bg},fg={fg},nobold]  {STATUS}",
        nb = sh.name_bg,
        st = sh.strong,
        bg = sh.band_bg,
        fg = sh.band_fg,
    )
}

/// The left side on the plain bar (no band): the marker in its own
/// colour, the name in bold.
fn left_plain(agent: &str) -> String {
    let m = marker(agent, |rgb| match rgb {
        Some((r, g, b)) => format!("#{r:02x}{g:02x}{b:02x}"),
        None => "default".to_string(),
    });
    format!("{m}#[default] #[bold]{NAME}#[nobold]  {STATUS}")
}

/// Global options (`set -g`, so every session's bar reads them) the
/// daemon keeps current (`daemon/src/bar.rs`): the newest release when
/// it is newer than the running rlord (`1.28.0`; unset otherwise), and
/// the command that updates this copy (`rlord update`).
pub const UPDATE_OPT: &str = "@rlord-update";
pub const UPDATE_CMD_OPT: &str = "@rlord-update-cmd";
/// A client at least this wide also gets the update command.
pub const UPDATE_CMD_WIDTH: u16 = 150;
/// The update notice's colour on a dark band, a light band, and the plain
/// bar: the list's accent blue, visible without reading as a warning.
pub const UPDATE_COLOURS: (&str, &str, &str) = ("#7fbfff", "#1d5fbf", "colour33");

/// The update notice as a bar shows it, `↑ 1.28.0` in bold (and
/// ` · rlord update` on a wide client), then a gap; nothing while
/// `UPDATE_OPT` is unset. `fg`: its colour (None: the bar's own). Ends
/// on the bar's own style. Free of unescaped commas but for those inside
/// its `#{…}`, so it can sit in any of rlord's formats.
pub fn update_piece(fg: Option<&str>) -> String {
    let colour = fg.map(|c| format!("#[fg={c}]")).unwrap_or_default();
    format!(
        "#{{?#{{{UPDATE_OPT}}},{colour}#[bold]↑ #{{{UPDATE_OPT}}}\
         #{{?#{{e|>=:#{{client_width}},{UPDATE_CMD_WIDTH}}}, · #{{{UPDATE_CMD_OPT}}},}}\
         #[nobold]#[default]   ,}}"
    )
}

/// The right side for one variant: the update notice, then each key a
/// chip and what it does.
fn right(hints: &[Hint], sh: &Shades, update_fg: &str) -> String {
    let keys: Vec<String> = hints
        .iter()
        .map(|h| {
            let body = format!(
                "#[bg={kb},fg={st},bold] {k} #[bg={bg},fg={fg},nobold] {w}",
                kb = sh.key_bg,
                st = sh.strong,
                k = h.key,
                bg = sh.band_bg,
                fg = sh.band_fg,
                w = h.what,
            );
            ranged(h, &body)
        })
        .collect();
    format!("{}{} ", update_piece(Some(update_fg)), keys.join("   "))
}

/// The right side on the plain bar: the update notice, the keys in bold.
fn right_plain(hints: &[Hint]) -> String {
    let keys: Vec<String> = hints
        .iter()
        .map(|h| ranged(h, &format!("#[bold]{}#[nobold] {}", h.key, h.what)))
        .collect();
    format!(
        "{}{} ",
        update_piece(Some(UPDATE_COLOURS.2)),
        keys.join("   ")
    )
}

/// The tmux options rlord's bar sets on a session (besides its own `@`
/// ones): unset when the user's whole profile brings theirs.
pub const BAR_OPTIONS: [&str; 8] = [
    "status",
    "status-style",
    "status-left",
    "status-left-length",
    "status-right",
    "status-right-length",
    "window-status-format",
    "window-status-current-format",
];

/// Every session option rlord's bar needs on an agent session (`agent`:
/// its agent's name; `tint`: `pick`'s), besides the name and status the
/// daemon keeps current. In the order to set them.
pub fn session_options(agent: &str, tint: &Tint, hints: &[Hint]) -> Vec<(&'static str, String)> {
    let band = |s: &Shades| format!("bg={},fg={}", s.band_bg, s.band_fg);
    vec![
        ("@rlord-band-dark", band(&tint.dark)),
        ("@rlord-band-light", band(&tint.light)),
        ("@rlord-left-dark", left(agent, &tint.dark, true)),
        ("@rlord-left-light", left(agent, &tint.light, false)),
        ("@rlord-left-plain", left_plain(agent)),
        (
            "@rlord-right-dark",
            right(hints, &tint.dark, UPDATE_COLOURS.0),
        ),
        (
            "@rlord-right-light",
            right(hints, &tint.light, UPDATE_COLOURS.1),
        ),
        ("@rlord-right-plain", right_plain(hints)),
        ("status", "on".into()),
        ("status-style", STATUS_STYLE.clone()),
        ("status-left", STATUS_LEFT.clone()),
        ("status-left-length", "90".into()),
        ("status-right", STATUS_RIGHT.clone()),
        // (Room for the update notice and its command too.)
        ("status-right-length", "100".into()),
        ("window-status-format", String::new()),
        ("window-status-current-format", String::new()),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hints() -> Vec<Hint> {
        vec![
            Hint {
                key: "⌥d".into(),
                what: "list",
                range: Some("home"),
            },
            Hint {
                key: "⌥o".into(),
                what: "overlord",
                range: None,
            },
        ]
    }

    /// `mix` gives a session the same tint every time, reaches all three,
    /// and a fixed setting wins.
    #[test]
    fn the_tint_is_stable_per_session_and_each_is_reachable() {
        let ids: Vec<String> = (0..60).map(|n| format!("01JX{n:04}ABCDEF")).collect();
        let mut seen = std::collections::HashSet::new();
        for id in &ids {
            let t = pick(BarTint::Mix, id);
            assert_eq!(t, pick(BarTint::Mix, &id.clone()));
            seen.insert(t.name);
        }
        assert_eq!(seen.len(), 3, "{seen:?}");
        for (setting, name) in [
            (BarTint::Iris, "iris"),
            (BarTint::Teal, "teal"),
            (BarTint::Slate, "slate"),
        ] {
            assert!(ids.iter().all(|id| pick(setting, id).name == name));
        }
        assert_eq!(TINTS[0].name, "iris");
        // Pinned: a change to the hash would recolour every session.
        assert_eq!(pick(BarTint::Mix, "01JX0000ABCDEF").name, "slate");
    }

    /// Colours tmux would misread as formats (`#D`, `#F`) never appear.
    #[test]
    fn colours_are_lowercase_hex() {
        let mut all: Vec<&str> = Vec::new();
        for t in TINTS {
            for s in [t.dark, t.light] {
                all.extend([s.band_bg, s.band_fg, s.key_bg, s.name_bg, s.strong]);
            }
        }
        for t in crate::agents::install::TOOLS {
            all.extend([t.bar_colour.0, t.bar_colour.1]);
        }
        for st in [
            "working",
            "waiting_input",
            "idle",
            "error",
            "starting",
            "background",
            "x",
        ] {
            let (d, l, _) = status_colours(st);
            all.extend([d, l]);
        }
        for c in all {
            assert!(
                c.len() == 7
                    && c.starts_with('#')
                    && c[1..]
                        .chars()
                        .all(|ch| ch.is_ascii_digit() || ('a'..='f').contains(&ch)),
                "{c}"
            );
        }
    }

    #[test]
    fn the_bar_formats() {
        let t = &TINTS[0];
        let opts = session_options("claude", t, &hints());
        let get = |k: &str| opts.iter().find(|(n, _)| *n == k).unwrap().1.clone();
        assert_eq!(get("@rlord-band-dark"), "bg=#262338,fg=#a9a3c8");
        assert_eq!(get("@rlord-band-light"), "bg=#ebe7f7,fg=#5e587c");
        // Marker in the agent's colour, the name chip, the status.
        assert_eq!(
            get("@rlord-left-dark"),
            " #[fg=#e8835f]✻ #[bg=#4a3f7e,fg=#efeaff,bold] #{=/32/…:@rlord-name} \
             #[bg=#262338,fg=#a9a3c8,nobold]  #{E:@rlord-status}"
        );
        assert!(
            get("@rlord-left-light").starts_with(" #[fg=#c4532f]✻ #[bg=#c9bbf2,fg=#221c3a,bold]")
        );
        assert_eq!(
            get("@rlord-left-plain"),
            " #[fg=#d97757]✻#[default] #[bold]#{=/32/…:@rlord-name}#[nobold]  #{E:@rlord-status}"
        );
        // The update notice (when set), then key chips; a click range
        // around each that has one.
        assert_eq!(
            get("@rlord-right-dark"),
            format!(
                "{}#[range=user|home]#[bg=#363150,fg=#efeaff,bold] ⌥d #[bg=#262338,fg=#a9a3c8,nobold] list#[norange]   \
                 #[bg=#363150,fg=#efeaff,bold] ⌥o #[bg=#262338,fg=#a9a3c8,nobold] overlord ",
                update_piece(Some("#7fbfff"))
            )
        );
        assert!(get("@rlord-right-light").starts_with(&update_piece(Some("#1d5fbf"))));
        assert_eq!(
            get("@rlord-right-plain"),
            format!(
                "{}#[range=user|home]#[bold]⌥d#[nobold] list#[norange]   #[bold]⌥o#[nobold] overlord ",
                update_piece(Some("colour33"))
            )
        );
        assert_eq!(get("status-right-length"), "100");
        assert_eq!(get("status-left"), *STATUS_LEFT);
        // Every tmux option it sets is one `BAR_OPTIONS` names.
        let native: Vec<&str> = opts
            .iter()
            .map(|(n, _)| *n)
            .filter(|n| !n.starts_with('@'))
            .collect();
        assert_eq!(native, BAR_OPTIONS);
        // The formats pick by `@rlord-theme`, plain when unset.
        assert_eq!(
            *STATUS_STYLE,
            "#{?#{==:#{@rlord-theme},dark},#{@rlord-band-dark},\
             #{?#{==:#{@rlord-theme},light},#{@rlord-band-light},bg=default#,fg=colour245}}"
        );
        // Codex's `_` is in the strong text colour; an unknown agent has no
        // marker.
        let codex = session_options("codex", t, &[]);
        assert!(codex[2]
            .1
            .starts_with(" #[fg=#6ea4f8]>#[fg=#efeaff]_ #[bg="));
        let none = session_options("mystery", t, &[]);
        assert!(none[2].1.starts_with(" #[bg=#4a3f7e"));
        assert_eq!(none[7].1, format!("{} ", update_piece(Some("colour33"))));
    }

    /// The bar's update notice: `↑ X.Y.Z` while `@rlord-update` is set,
    /// the command too on a wide client, nothing otherwise. (tmux draws
    /// it: `tmux.rs`'s private-server test.)
    #[test]
    fn the_update_piece() {
        assert_eq!(
            update_piece(Some("#7fbfff")),
            "#{?#{@rlord-update},#[fg=#7fbfff]#[bold]↑ #{@rlord-update}\
             #{?#{e|>=:#{client_width},150}, · #{@rlord-update-cmd},}#[nobold]#[default]   ,}"
        );
        // In the bar's own colour (the overlord's).
        assert!(update_piece(None).starts_with("#{?#{@rlord-update},#[bold]↑ "));
        // Colours tmux reads as colours (not `#D`/`#F` formats).
        for c in [UPDATE_COLOURS.0, UPDATE_COLOURS.1] {
            assert!(c.len() == 7 && c == c.to_lowercase(), "{c}");
        }
    }

    #[test]
    fn status_values() {
        assert_eq!(
            status_value("idle", 0),
            "#[fg=#{?#{==:#{@rlord-theme},dark},#6fd6d0,#{?#{==:#{@rlord-theme},light},#0f7f86,colour37}}]○ your turn"
        );
        assert!(status_value("waiting_input", 0).ends_with("]◐ needs you"));
        assert!(status_value("background", 2).ends_with("]◔ waiting on 2 background tasks"));
        assert!(status_value("background", 1).ends_with(" task"));
        assert!(status_value("#odd", 0).ends_with("]##odd"));
        assert_eq!(name_value("a #1"), "a ##1");
        assert_eq!(
            inline_hints(&hints()),
            "#[range=user|home]⌥d list#[norange] · ⌥o overlord"
        );
    }
}
