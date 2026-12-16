//! Color themes: rlord's own plus ports of popular terminal themes. Plain
//! data, shared by the TUI (ratatui colors) and the daemon (tmux colors for
//! the overlord's bar and overlay border).
//!
//! `theme` in the config is a family (`catppuccin`: follows the system's
//! light/dark appearance) or one variant (`catppuccin-latte`: fixed).

/// A color: 256-palette index (follows the terminal's palette) or RGB.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rgb {
    Indexed(u8),
    Hex(u8, u8, u8),
}

impl Rgb {
    /// tmux's spelling (`colour141`, `#cba6f7`).
    pub fn tmux(self) -> String {
        match self {
            Rgb::Indexed(i) => format!("colour{i}"),
            Rgb::Hex(r, g, b) => format!("#{r:02x}{g:02x}{b:02x}"),
        }
    }
}

impl Rgb {
    /// `#rrggbb`: a hex colour as is; an index as xterm's 256-colour
    /// palette draws it (its 16 base colours as xterm's defaults).
    pub fn hex(self) -> String {
        let (r, g, b) = match self {
            Rgb::Hex(r, g, b) => (r, g, b),
            Rgb::Indexed(n) => xterm_rgb(n),
        };
        format!("#{r:02x}{g:02x}{b:02x}")
    }
}

/// xterm's 256-colour palette.
fn xterm_rgb(n: u8) -> (u8, u8, u8) {
    const BASE: [(u8, u8, u8); 16] = [
        (0, 0, 0),
        (205, 0, 0),
        (0, 205, 0),
        (205, 205, 0),
        (0, 0, 238),
        (205, 0, 205),
        (0, 205, 205),
        (229, 229, 229),
        (127, 127, 127),
        (255, 0, 0),
        (0, 255, 0),
        (255, 255, 0),
        (92, 92, 255),
        (255, 0, 255),
        (0, 255, 255),
        (255, 255, 255),
    ];
    match n {
        0..=15 => BASE[n as usize],
        16..=231 => {
            let lvl = |v: u8| if v == 0 { 0 } else { 55 + 40 * v };
            let n = n - 16;
            (lvl(n / 36), lvl(n / 6 % 6), lvl(n % 6))
        }
        _ => {
            let v = 8 + 10 * (n - 232);
            (v, v, v)
        }
    }
}

/// The background of a terminal drawn in a theme with none of its own
/// (rlord-dark keeps the terminal's): the web page's dark terminal.
const TERM_BG_DARK: Rgb = h(0x0d0d10);

impl Palette {
    /// The theme as a terminal's colours (the web page's xterm.js), in
    /// xterm.js's names: background, foreground, cursor, selection and the
    /// 16 ANSI colours, each `#rrggbb`. The ANSI hues are the theme's own
    /// (blue is its accent, magenta its pink, bright magenta the
    /// overlord's colour); black and white swap ends on a light theme.
    pub fn terminal(&self) -> Vec<(&'static str, String)> {
        let bg = self
            .bg
            .unwrap_or(if self.dark { TERM_BG_DARK } else { h(0xffffff) });
        let (black, bright_black, white, bright_white) = if self.dark {
            (self.border, self.faint, self.muted, self.text)
        } else {
            (self.text, self.muted, self.border, self.chip)
        };
        [
            ("background", bg),
            ("foreground", self.text),
            ("cursor", self.accent),
            ("cursorAccent", bg),
            ("selectionBackground", self.surface),
            ("black", black),
            ("red", self.red),
            ("green", self.green),
            ("yellow", self.yellow),
            ("blue", self.accent),
            ("magenta", self.pink),
            ("cyan", self.cyan),
            ("white", white),
            ("brightBlack", bright_black),
            ("brightRed", self.red),
            ("brightGreen", self.green),
            ("brightYellow", self.yellow),
            ("brightBlue", self.accent),
            ("brightMagenta", self.overlord),
            ("brightCyan", self.cyan),
            ("brightWhite", bright_white),
        ]
        .into_iter()
        .map(|(k, c)| (k, c.hex()))
        .collect()
    }
}

/// The desktop web page's background in a dark theme with none of its own
/// (rlord-dark): a shade off its terminal's, as the page has always been.
const PAGE_BG_DARK: Rgb = h(0x121214);

impl Palette {
    /// The theme as the desktop web page's own colours, in the page's
    /// token names (its CSS custom properties without `--`), each
    /// `#rrggbb`: the page around the terminal follows the same theme as
    /// the terminal and the TUI. The names keep the meaning they have in
    /// the page's CSS: `accent` is what can be acted on (the overlord's
    /// colour, as the page has always drawn it), `info` the theme's own
    /// accent, `ok`/`warn`/`bad` its green, yellow and red. `st-*` are
    /// the statuses in the TUI's colours.
    pub fn page(&self) -> Vec<(&'static str, String)> {
        let bg = self
            .bg
            .unwrap_or(if self.dark { PAGE_BG_DARK } else { h(0xffffff) });
        let mix = |a: Rgb, b: Rgb, pct: u16| -> Rgb {
            let rgb = |c: Rgb| match c {
                Rgb::Hex(r, g, b) => (r, g, b),
                Rgb::Indexed(n) => xterm_rgb(n),
            };
            let (a, b) = (rgb(a), rgb(b));
            let m = |x: u8, y: u8| ((x as u16 * (100 - pct) + y as u16 * pct + 50) / 100) as u8;
            Rgb::Hex(m(a.0, b.0), m(a.1, b.1), m(a.2, b.2))
        };
        [
            ("bg", bg),
            // A bar or card on the page: a step towards the text.
            ("panel", mix(bg, self.text, 4)),
            ("fg", self.text),
            ("dim", self.muted),
            ("faint", self.faint),
            // Rules between things: the theme's border, half-way to the page.
            ("line", mix(bg, self.border, 50)),
            ("accent", self.overlord),
            ("info", self.accent),
            ("ok", self.green),
            ("warn", self.yellow),
            ("bad", self.red),
            // A banner over the page: a wash of the overlord's colour.
            ("banner", mix(bg, self.overlord, 15)),
            // Each status in the TUI's colour (`theme::status_parts`,
            // `state_chip`), so a status reads the same on both screens.
            ("st-working", self.green),
            ("st-waiting", self.yellow),
            ("st-idle", self.cyan),
            ("st-error", self.red),
            ("st-starting", self.overlord),
            ("st-stopped", self.faint),
            ("st-limited", self.yellow),
            ("st-background", self.accent),
        ]
        .into_iter()
        .map(|(k, c)| (k, c.hex()))
        .collect()
    }
}

const fn h(hex: u32) -> Rgb {
    Rgb::Hex((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}
const fn i(n: u8) -> Rgb {
    Rgb::Indexed(n)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Palette {
    pub name: &'static str,
    pub dark: bool,
    /// Painted behind everything; None keeps the terminal's own background.
    pub bg: Option<Rgb>,
    /// Selected row.
    pub surface: Rgb,
    /// Behind the session list and details while the archived view is
    /// shown: a faint tint (warm where the theme paints its own background;
    /// on rlord-dark, which doesn't, a grey tint), so it is clearly not the
    /// live list. Kept off `surface` so the selected row still stands out.
    pub archived_bg: Rgb,
    /// Chips: tabs, keycaps.
    pub chip: Rgb,
    pub border: Rgb,
    pub faint: Rgb,
    pub muted: Rgb,
    pub text: Rgb,
    /// Text on accent/colored chips.
    pub on_accent: Rgb,
    pub accent: Rgb,
    /// The accent, quieter: list headers whose content can be switched
    /// (the time and Usage columns) while they aren't the sort, and the
    /// toolbar controls that switch them.
    pub accent_dim: Rgb,
    pub overlord: Rgb,
    pub green: Rgb,
    pub yellow: Rgb,
    pub red: Rgb,
    pub cyan: Rgb,
    pub orange: Rgb,
    pub pink: Rgb,
    /// A session's description (the details pane): a light blue on dark
    /// themes, a readable blue on light ones; never yellow (it reads as a
    /// warning) and apart from `cyan` (the branch beside it).
    pub desc: Rgb,
    /// The session list's dividers (`╌╌ older than 24 hours ╌╌`): soft
    /// but plain to see, a quiet step of the accent between `faint` and
    /// `accent_dim`, louder than the panel borders.
    pub divider: Rgb,
}

impl Palette {
    /// Colors handed out to groups (`#tag` chips), stable per tag.
    pub fn tag_colors(&self) -> [Rgb; 8] {
        [
            self.accent,
            self.green,
            self.yellow,
            self.overlord,
            self.cyan,
            self.orange,
            self.pink,
            self.red,
        ]
    }
}

pub const THEMES: &[Palette] = &[
    Palette {
        name: "rlord-dark",
        dark: true,
        bg: None,
        surface: i(236),
        archived_bg: i(234),
        chip: i(237),
        border: i(238),
        faint: i(240),
        muted: i(245),
        text: i(252),
        on_accent: i(16),
        accent: i(75),
        accent_dim: i(67),
        overlord: i(141),
        green: i(114),
        yellow: i(221),
        red: i(203),
        cyan: i(80),
        orange: i(209),
        pink: i(176),
        desc: i(117),
        divider: i(103),
    },
    Palette {
        name: "rlord-light",
        dark: false,
        // Painted: a terminal left dark while macOS is light (kitty doesn't
        // follow the system by default) would otherwise show light-theme
        // text on black.
        bg: Some(i(255)),
        surface: i(254),
        archived_bg: i(230),
        chip: i(253),
        border: i(250),
        faint: i(246),
        muted: i(242),
        text: i(236),
        on_accent: i(231),
        accent: i(26),
        accent_dim: i(24),
        overlord: i(91),
        green: i(28),
        yellow: i(136),
        red: i(160),
        cyan: i(30),
        orange: i(166),
        pink: i(162),
        desc: i(25),
        divider: i(103),
    },
    Palette {
        name: "catppuccin-mocha",
        dark: true,
        bg: Some(h(0x1e1e2e)),
        surface: h(0x313244),
        archived_bg: h(0x292834),
        chip: h(0x45475a),
        border: h(0x45475a),
        faint: h(0x6c7086),
        muted: h(0xa6adc8),
        text: h(0xcdd6f4),
        on_accent: h(0x1e1e2e),
        accent: h(0x89b4fa),
        accent_dim: h(0x7a92c0),
        overlord: h(0xcba6f7),
        green: h(0xa6e3a1),
        yellow: h(0xf9e2af),
        red: h(0xf38ba8),
        cyan: h(0x94e2d5),
        orange: h(0xfab387),
        pink: h(0xf5c2e7),
        desc: h(0x74c7ec),
        divider: h(0x7483a6),
    },
    Palette {
        name: "catppuccin-latte",
        dark: false,
        bg: Some(h(0xeff1f5)),
        surface: h(0xccd0da),
        archived_bg: h(0xede7df),
        chip: h(0xbcc0cc),
        border: h(0xbcc0cc),
        faint: h(0x9ca0b0),
        muted: h(0x6c6f85),
        text: h(0x4c4f69),
        on_accent: h(0xeff1f5),
        accent: h(0x1e66f5),
        accent_dim: h(0x456abd),
        overlord: h(0x8839ef),
        green: h(0x40a02b),
        yellow: h(0xdf8e1d),
        red: h(0xd20f39),
        cyan: h(0x179299),
        orange: h(0xfe640b),
        pink: h(0xea76cb),
        desc: h(0x1e66f5),
        divider: h(0x6c82b7),
    },
    Palette {
        name: "tokyonight-night",
        dark: true,
        bg: Some(h(0x1a1b26)),
        surface: h(0x292e42),
        archived_bg: h(0x242229),
        chip: h(0x3b4261),
        border: h(0x3b4261),
        faint: h(0x565f89),
        muted: h(0x737aa2),
        text: h(0xc0caf5),
        on_accent: h(0x1a1b26),
        accent: h(0x7aa2f7),
        accent_dim: h(0x6880c0),
        overlord: h(0xbb9af7),
        green: h(0x9ece6a),
        yellow: h(0xe0af68),
        red: h(0xf7768e),
        cyan: h(0x7dcfff),
        orange: h(0xff9e64),
        pink: h(0x1abc9c),
        desc: h(0x7aa2f7),
        divider: h(0x6071a7),
    },
    Palette {
        name: "tokyonight-day",
        dark: false,
        bg: Some(h(0xe1e2e7)),
        surface: h(0xc4c8da),
        archived_bg: h(0xd8d6d6),
        chip: h(0xb7c1e3),
        border: h(0xa8aecb),
        faint: h(0x848cb5),
        muted: h(0x68709a),
        text: h(0x3760bf),
        on_accent: h(0xe1e2e7),
        accent: h(0x2e7de9),
        accent_dim: h(0x385fa8),
        overlord: h(0x9854f1),
        green: h(0x587539),
        yellow: h(0x8c6c3e),
        red: h(0xf52a65),
        cyan: h(0x007197),
        orange: h(0xb15c00),
        pink: h(0x118c74),
        desc: h(0x2e7de9),
        divider: h(0x5a73ae),
    },
    Palette {
        name: "gruvbox-dark",
        dark: true,
        bg: Some(h(0x282828)),
        surface: h(0x3c3836),
        archived_bg: h(0x322f28),
        chip: h(0x504945),
        border: h(0x504945),
        faint: h(0x928374),
        muted: h(0xa89984),
        text: h(0xebdbb2),
        on_accent: h(0x282828),
        accent: h(0x83a598),
        accent_dim: h(0x458588),
        overlord: h(0xd3869b),
        green: h(0xb8bb26),
        yellow: h(0xfabd2f),
        red: h(0xfb4934),
        cyan: h(0x8ec07c),
        orange: h(0xfe8019),
        pink: h(0xd3869b),
        desc: h(0x83a598),
        divider: h(0x68847f),
    },
    Palette {
        name: "gruvbox-light",
        dark: false,
        bg: Some(h(0xfbf1c7)),
        surface: h(0xebdbb2),
        archived_bg: h(0xf4e5b5),
        chip: h(0xd5c4a1),
        border: h(0xd5c4a1),
        faint: h(0x928374),
        muted: h(0x7c6f64),
        text: h(0x3c3836),
        on_accent: h(0xfbf1c7),
        accent: h(0x076678),
        accent_dim: h(0x3a7578),
        overlord: h(0x8f3f71),
        green: h(0x79740e),
        yellow: h(0xb57614),
        red: h(0x9d0006),
        cyan: h(0x427b58),
        orange: h(0xaf3a03),
        pink: h(0x8f3f71),
        desc: h(0x076678),
        divider: h(0x627b76),
    },
    Palette {
        name: "solarized-dark",
        dark: true,
        bg: Some(h(0x002b36)),
        surface: h(0x073642),
        archived_bg: h(0x093033),
        chip: h(0x0f4a57),
        border: h(0x0f4a57),
        faint: h(0x586e75),
        muted: h(0x839496),
        text: h(0x93a1a1),
        on_accent: h(0x002b36),
        accent: h(0x268bd2),
        accent_dim: h(0x3f7ca3),
        overlord: h(0x6c71c4),
        green: h(0x859900),
        yellow: h(0xb58900),
        red: h(0xdc322f),
        cyan: h(0x2aa198),
        orange: h(0xcb4b16),
        pink: h(0xd33682),
        desc: h(0x268bd2),
        divider: h(0x4a768e),
    },
    Palette {
        name: "solarized-light",
        dark: false,
        bg: Some(h(0xfdf6e3)),
        surface: h(0xeee8d5),
        archived_bg: h(0xf6ebcc),
        chip: h(0xe4ddc8),
        border: h(0xddd6c1),
        faint: h(0x93a1a1),
        muted: h(0x657b83),
        text: h(0x586e75),
        on_accent: h(0xfdf6e3),
        accent: h(0x268bd2),
        accent_dim: h(0x2f6f99),
        overlord: h(0x6c71c4),
        green: h(0x859900),
        yellow: h(0xb58900),
        red: h(0xdc322f),
        cyan: h(0x2aa198),
        orange: h(0xcb4b16),
        pink: h(0xd33682),
        desc: h(0x268bd2),
        divider: h(0x5c869d),
    },
    Palette {
        name: "nord",
        dark: true,
        bg: Some(h(0x2e3440)),
        surface: h(0x3b4252),
        archived_bg: h(0x373c44),
        chip: h(0x434c5e),
        border: h(0x434c5e),
        faint: h(0x616e88),
        muted: h(0x9aa5b8),
        text: h(0xeceff4),
        on_accent: h(0x2e3440),
        accent: h(0x88c0d0),
        accent_dim: h(0x5e81ac),
        overlord: h(0xb48ead),
        green: h(0xa3be8c),
        yellow: h(0xebcb8b),
        red: h(0xbf616a),
        cyan: h(0x8fbcbb),
        orange: h(0xd08770),
        pink: h(0x81a1c1),
        desc: h(0x81a1c1),
        divider: h(0x5f789c),
    },
    Palette {
        name: "dracula",
        dark: true,
        bg: Some(h(0x282a36)),
        surface: h(0x44475a),
        archived_bg: h(0x32343a),
        chip: h(0x44475a),
        border: h(0x44475a),
        faint: h(0x6272a4),
        muted: h(0x9ea8c7),
        text: h(0xf8f8f2),
        on_accent: h(0x282a36),
        accent: h(0xbd93f9),
        accent_dim: h(0x9082ce),
        overlord: h(0xff79c6),
        green: h(0x50fa7b),
        yellow: h(0xf1fa8c),
        red: h(0xff5555),
        cyan: h(0x8be9fd),
        orange: h(0xffb86c),
        pink: h(0xff79c6),
        desc: h(0x8aa9f9),
        divider: h(0x7b7bbb),
    },
];

/// Families with a dark and a light variant; `theme = "<family>"` follows
/// the system appearance. Single-variant themes (nord, dracula) are used in
/// both.
const FAMILIES: &[(&str, &str, &str)] = &[
    ("rlord", "rlord-dark", "rlord-light"),
    ("catppuccin", "catppuccin-mocha", "catppuccin-latte"),
    ("tokyonight", "tokyonight-night", "tokyonight-day"),
    ("gruvbox", "gruvbox-dark", "gruvbox-light"),
    ("solarized", "solarized-dark", "solarized-light"),
];

/// Every name `theme` accepts.
pub fn names() -> Vec<&'static str> {
    FAMILIES
        .iter()
        .map(|f| f.0)
        .chain(THEMES.iter().map(|t| t.name))
        .collect()
}

pub fn by_name(name: &str) -> Option<&'static Palette> {
    THEMES.iter().find(|t| t.name == name)
}

/// Whether `theme` changes with the system appearance (a family name).
pub fn follows_system(theme: &str) -> bool {
    FAMILIES.iter().any(|f| f.0 == theme.trim())
}

/// The palette for config `theme` under the given appearance. Unknown names
/// fall back to rlord's own.
pub fn resolve(theme: &str, dark: bool) -> &'static Palette {
    let theme = theme.trim();
    let name = FAMILIES
        .iter()
        .find(|f| f.0 == theme)
        .map(|f| if dark { f.1 } else { f.2 })
        .unwrap_or(theme);
    by_name(name)
        .unwrap_or_else(|| by_name(if dark { "rlord-dark" } else { "rlord-light" }).unwrap())
}

/// The last `system_is_dark_fresh` answer, and when it was read.
static LAST_DARK: std::sync::Mutex<Option<(std::time::Instant, bool)>> =
    std::sync::Mutex::new(None);

/// `system_is_dark`, asked at most every few seconds: only for the
/// overlay-open path (a key press), where asking spawns a process every
/// time. Anything that follows a light/dark flip (`overlord.style`) asks
/// `system_is_dark_fresh`, which also refreshes this.
pub fn system_is_dark_cached() -> bool {
    const FRESH: std::time::Duration = std::time::Duration::from_secs(10);
    let last = *LAST_DARK.lock().unwrap_or_else(|e| e.into_inner());
    match last {
        Some((at, dark)) if at.elapsed() < FRESH => dark,
        _ => system_is_dark_fresh(),
    }
}

/// `system_is_dark`, asked now, and kept for `system_is_dark_cached`.
pub fn system_is_dark_fresh() -> bool {
    let dark = system_is_dark();
    *LAST_DARK.lock().unwrap_or_else(|e| e.into_inner()) = Some((std::time::Instant::now(), dark));
    dark
}

/// Whether the system is in dark mode. `RLORD_APPEARANCE=light|dark`
/// overrides. macOS: the global `AppleInterfaceStyle` (absent = light).
/// Linux: GNOME's `color-scheme` setting (`prefer-dark`), read with
/// `gsettings` when it's there. Otherwise, dark.
pub fn system_is_dark() -> bool {
    match std::env::var("RLORD_APPEARANCE").ok().as_deref() {
        Some("light") => return false,
        Some("dark") => return true,
        _ => {}
    }
    if cfg!(target_os = "macos") {
        return std::process::Command::new("defaults")
            .args(["read", "-g", "AppleInterfaceStyle"])
            .stderr(std::process::Stdio::null())
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim() == "Dark")
            .unwrap_or(true);
    }
    let gsettings = std::process::Command::new("gsettings")
        .args(["get", "org.gnome.desktop.interface", "color-scheme"])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output();
    match gsettings {
        // `'default'` doesn't say light: many desktops leave it there.
        Ok(o) if o.status.success() => {
            let v = String::from_utf8_lossy(&o.stdout);
            !v.contains("prefer-light")
        }
        _ => true,
    }
}

/// A small hash that is the same in every build and on every machine
/// (djb2, xor): for colours picked per name or id (the list's tag
/// colours, the agent bar's tint), so they never change between runs.
pub fn stable_hash(s: &str) -> u32 {
    s.bytes()
        .fold(5381u32, |h, b| h.wrapping_mul(33) ^ u32::from(b))
}

/// macOS: succeeds in dark mode.
const MACOS_DARK: &str = "defaults read -g AppleInterfaceStyle 2>/dev/null | grep -q Dark";
/// GNOME's `color-scheme`, piped on to a `grep`.
const GNOME_SCHEME: &str = "gsettings get org.gnome.desktop.interface color-scheme 2>/dev/null";

/// A shell command that succeeds when the system is in dark mode, for
/// tmux's `if-shell` (the same checks as [`system_is_dark`]).
pub fn dark_shell_check() -> String {
    if cfg!(target_os = "macos") {
        MACOS_DARK.to_string()
    } else {
        format!("! {GNOME_SCHEME} | grep -q prefer-light")
    }
}

/// Shell commands for tmux's `if-shell` that succeed only when the system
/// is surely dark / surely light: (dark, light). When neither can tell
/// (Linux without GNOME's `color-scheme`, or set to `default`), both fail.
/// `RLORD_APPEARANCE=light|dark` (as [`system_is_dark`]) fixes the pick.
pub fn appearance_shell_checks() -> (String, String) {
    let fixed = |dark: bool| {
        let (yes, no) = ("true".to_string(), "false".to_string());
        if dark {
            (yes, no)
        } else {
            (no, yes)
        }
    };
    match std::env::var("RLORD_APPEARANCE").ok().as_deref() {
        Some("dark") => return fixed(true),
        Some("light") => return fixed(false),
        _ => {}
    }
    if cfg!(target_os = "macos") {
        (MACOS_DARK.to_string(), format!("! {MACOS_DARK}"))
    } else {
        (
            format!("{GNOME_SCHEME} | grep -q prefer-dark"),
            format!("{GNOME_SCHEME} | grep -q prefer-light"),
        )
    }
}

#[cfg(test)]
mod tests {

    use super::*;

    /// Pinned: a change would recolour every tag and agent bar.
    #[test]
    fn the_stable_hash_is_pinned() {
        assert_eq!(stable_hash("api"), 193_410_269);
        assert_eq!(stable_hash(""), 5381);
    }

    #[test]
    fn terminal_colours() {
        let t = |name: &str, dark: bool| {
            resolve(name, dark)
                .terminal()
                .into_iter()
                .collect::<std::collections::HashMap<_, _>>()
        };
        // rlord-dark keeps the page's dark terminal; its text is 252.
        let d = t("rlord", true);
        assert_eq!(d["background"], "#0d0d10");
        assert_eq!(d["foreground"], "#d0d0d0");
        assert_eq!(d["blue"], Rgb::Indexed(75).hex());
        // A painted theme's own background and accent.
        let m = t("catppuccin", true);
        assert_eq!(m["background"], "#1e1e2e");
        assert_eq!(m["cursor"], "#89b4fa");
        assert_eq!(t("catppuccin", false)["background"], "#eff1f5");
        // Every theme: 21 colours, all `#rrggbb`.
        for p in THEMES {
            let c = p.terminal();
            assert_eq!(c.len(), 21, "{}", p.name);
            for (k, v) in c {
                assert!(v.len() == 7 && v.starts_with('#'), "{} {k} {v}", p.name);
            }
        }
        assert_eq!(Rgb::Indexed(255).hex(), "#eeeeee");
        assert_eq!(Rgb::Indexed(16).hex(), "#000000");
        assert_eq!(Rgb::Indexed(231).hex(), "#ffffff");
    }

    #[test]
    fn page_colours() {
        let t = |name: &str, dark: bool| {
            resolve(name, dark)
                .page()
                .into_iter()
                .collect::<std::collections::HashMap<_, _>>()
        };
        // rlord-dark: the page as it was before it followed the theme.
        let d = t("rlord", true);
        assert_eq!(d["bg"], "#121214");
        assert_eq!(d["fg"], "#d0d0d0");
        assert_eq!(d["accent"], Rgb::Indexed(141).hex());
        // A painted theme: its own background, under the terminal too.
        let l = t("catppuccin", false);
        assert_eq!(l["bg"], "#eff1f5");
        assert_eq!(l["bg"], resolve("catppuccin", false).terminal()[0].1);
        assert_eq!(l["fg"], "#4c4f69");
        // Statuses in the TUI's colours: working green, your turn cyan.
        let dark = resolve("rlord", true);
        assert_eq!(d["st-working"], dark.green.hex());
        assert_eq!(d["st-idle"], dark.cyan.hex());
        assert_eq!(d["st-waiting"], dark.yellow.hex());
        // Every theme: the same names, all `#rrggbb`; text far from the page.
        let lum = |hex: &str| {
            let n = u32::from_str_radix(&hex[1..], 16).unwrap();
            ((n >> 16) & 255) + ((n >> 8) & 255) + (n & 255)
        };
        for p in THEMES {
            let c = p.page();
            assert_eq!(c.len(), 20, "{}", p.name);
            for (k, v) in &c {
                assert!(v.len() == 7 && v.starts_with('#'), "{} {k} {v}", p.name);
            }
            let get = |k: &str| c.iter().find(|x| x.0 == k).unwrap().1.clone();
            let (bg, fg) = (lum(&get("bg")), lum(&get("fg")));
            assert!(
                bg.abs_diff(fg) > 250,
                "{}: text too close to the page",
                p.name
            );
            assert_eq!(
                p.dark,
                bg < fg,
                "{}: dark is light text on a dark page",
                p.name
            );
        }
    }

    /// Approximate RGB of a colour (xterm's 256-colour palette for an
    /// index; the 16 base colours vary by terminal and aren't used here).
    fn approx(c: Rgb) -> (i32, i32, i32) {
        match c {
            Rgb::Hex(r, g, b) => (r as i32, g as i32, b as i32),
            Rgb::Indexed(n @ 16..=231) => {
                let lvl = |v: u8| if v == 0 { 0 } else { 55 + 40 * v as i32 };
                let n = n - 16;
                (lvl(n / 36), lvl(n / 6 % 6), lvl(n % 6))
            }
            Rgb::Indexed(n @ 232..=255) => {
                let v = 8 + 10 * (n as i32 - 232);
                (v, v, v)
            }
            Rgb::Indexed(n) => panic!("base colour {n} has no fixed RGB"),
        }
    }

    /// Every theme has an archived tint: visibly off the background (so it
    /// shows) and off the selected row's `surface` (so the selection still
    /// does), but near the background's lightness (subtle, text readable).
    /// rlord-dark has no background of its own: its tint stays as dark as
    /// a typical terminal's, under `surface`.
    #[test]
    fn every_theme_has_a_subtle_archived_tint() {
        let dist = |a: (i32, i32, i32), b: (i32, i32, i32)| {
            (a.0 - b.0).abs() + (a.1 - b.1).abs() + (a.2 - b.2).abs()
        };
        let lum = |c: (i32, i32, i32)| (c.0 + c.1 + c.2) / 3;
        assert_eq!(approx(i(234)), (28, 28, 28));
        assert_eq!(approx(i(230)), (255, 255, 215));
        for p in THEMES {
            let tint = approx(p.archived_bg);
            let surface = approx(p.surface);
            // A real gap to the selected row, or the selection vanishes.
            assert!(dist(tint, surface) >= 20, "{}: too near surface", p.name);
            match p.bg {
                Some(bg) => {
                    let bg = approx(bg);
                    assert!(dist(tint, bg) >= 9, "{}: too near bg", p.name);
                    assert!(dist(tint, bg) <= 70, "{}: too loud", p.name);
                }
                // No background of its own: at least a clear step of
                // lightness under the selected row.
                None => assert!(lum(surface) - lum(tint) >= 15, "{}", p.name),
            }
            let l = lum(tint);
            assert!(if p.dark { l < 70 } else { l > 190 }, "{}: {l}", p.name);
        }
    }

    /// WCAG contrast ratio of two colours.
    fn contrast(a: Rgb, b: Rgb) -> f64 {
        let lum = |c: Rgb| {
            let (r, g, b) = approx(c);
            let ch = |v: i32| {
                let v = v as f64 / 255.0;
                if v <= 0.03928 {
                    v / 12.92
                } else {
                    ((v + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * ch(r) + 0.7152 * ch(g) + 0.0722 * ch(b)
        };
        let (x, y) = (lum(a), lum(b));
        (x.max(y) + 0.05) / (x.min(y) + 0.05)
    }

    /// The list's dividers read stronger than the panel borders (they mark
    /// something), yet stay under the text (they're not content).
    #[test]
    fn dividers_sit_between_the_borders_and_the_text() {
        for p in THEMES {
            // (rlord-dark keeps the terminal's background: a dark one.)
            let bg = p.bg.unwrap_or(i(16));
            let d = contrast(p.divider, bg);
            assert!(d > contrast(p.border, bg), "{}: {d:.2}:1", p.name);
            assert!(d < contrast(p.text, bg), "{}: {d:.2}:1", p.name);
            assert!(d >= 2.0, "{}: {d:.2}:1", p.name);
        }
    }

    /// `accent_dim` labels text (switchable column headers, toolbar
    /// values): on a light background it must still read as text (WCAG
    /// AA, 4.5:1), not fade into it.
    #[test]
    fn accent_dim_reads_on_light_themes() {
        for p in THEMES.iter().filter(|p| !p.dark) {
            let bg = p.bg.expect("light themes paint a background");
            let c = contrast(p.accent_dim, bg);
            assert!(c >= 4.5, "{}: accent_dim {c:.2}:1", p.name);
            assert_ne!(p.accent_dim, p.accent, "{}", p.name);
        }
    }

    #[test]
    fn families_follow_the_appearance_and_names_resolve() {
        assert_eq!(resolve("catppuccin", true).name, "catppuccin-mocha");
        assert_eq!(resolve("catppuccin", false).name, "catppuccin-latte");
        assert_eq!(resolve("gruvbox-light", true).name, "gruvbox-light");
        assert_eq!(resolve("nord", false).name, "nord");
        assert_eq!(resolve("no-such", false).name, "rlord-light");
        assert!(follows_system("rlord") && !follows_system("dracula"));
        for n in names() {
            let p = resolve(n, true);
            assert!(by_name(p.name).is_some(), "{n}");
        }
        assert_eq!(h(0xcba6f7).tmux(), "#cba6f7");
        assert_eq!(i(141).tmux(), "colour141");
    }
}
