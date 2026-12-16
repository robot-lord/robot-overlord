//! User configuration (`config.toml`). Every key is optional; missing keys
//! take the defaults below, so an empty or absent file is a valid config.

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::paths;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Layout {
    /// Session list on the left, preview on the right.
    #[default]
    Side,
    /// List on top, preview below.
    Stack,
}

/// TUI key bindings, as strings: a single character (`q`, `R`), a named key
/// (`enter`, `esc`, `tab`, `up`, `f5`, `space`), optionally prefixed with
/// `ctrl-` / `alt-`. Shift on letters is expressed by the uppercase letter.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Keys {
    pub quit: String,
    pub up: String,
    pub down: String,
    pub top: String,
    pub bottom: String,
    pub attach: String,
    /// New session via the overlord: a request plus a few defaults.
    pub new: String,
    /// Fork the selected session (a small form).
    pub fork: String,
    pub restart: String,
    pub stop: String,
    pub archive: String,
    pub unarchive: String,
    pub rename: String,
    pub pin: String,
    pub toggle_archived: String,
    pub sort: String,
    pub reverse_sort: String,
    /// Cycle what the Usage column shows: turns, tokens, context.
    pub usage: String,
    /// The list dividers' settings (`[list.dividers]`).
    pub dividers: String,
    pub filter: String,
    pub toggle_log: String,
    pub describe: String,
    pub notes: String,
    /// Show/hide the overlord overlay. Defaults to Alt-O (Option-O on a
    /// Mac), the same key
    /// that summons it from any pane.
    pub overlord: String,
    /// Switch between the sessions tab (flat list) and the groups tab.
    pub switch_tab: String,
    /// Step left / right along sessions tab ⇄ group list ⇄ inside a group.
    /// A user binding of the same key to another action wins.
    pub sessions_tab: String,
    pub groups_tab: String,
    /// Edit the selected session's tags (tags are the groups).
    pub tags: String,
    pub cancel: String,
    /// The cheat sheet: every key, and what to ask the overlord.
    pub help: String,
    /// The command launcher: the less frequent things, by name.
    pub command: String,
}

impl Default for Keys {
    fn default() -> Self {
        Keys {
            quit: "Q".into(),
            up: "k".into(),
            down: "j".into(),
            top: "g".into(),
            bottom: "G".into(),
            attach: "enter".into(),
            new: "n".into(),
            fork: "f".into(),
            restart: "r".into(),
            stop: "S".into(),
            archive: "x".into(),
            unarchive: "u".into(),
            rename: "R".into(),
            pin: "p".into(),
            toggle_archived: "a".into(),
            sort: "o".into(),
            reverse_sort: "O".into(),
            usage: "U".into(),
            dividers: "-".into(),
            filter: "/".into(),
            toggle_log: "l".into(),
            describe: "D".into(),
            notes: "E".into(),
            overlord: "M-o".into(),
            switch_tab: "tab".into(),
            sessions_tab: "H".into(),
            groups_tab: "L".into(),
            tags: "#".into(),
            cancel: "esc".into(),
            help: "?".into(),
            command: ":".into(),
        }
    }
}

/// tmux root-table bindings rlord installs server-wide so they work inside
/// any agent pane. tmux key syntax (`C-q`, `M-]`, `F5`). Empty = disabled.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct TmuxKeys {
    /// Jump back to the rlord TUI (or detach, if you attached from outside tmux).
    /// Default `M-d`: Option/Alt + a home-row key, since this is pressed constantly.
    pub back: String,
    /// Cycle to the next / previous live session without going home.
    pub next: String,
    pub prev: String,
    /// From any pane: jump to rlord with the overlord overlay open; in rlord:
    /// toggle the overlay.
    pub overlord: String,
    /// In the overlord's overlay: switch to the next agent's overlord (the
    /// overlay reads it; tmux doesn't bind it). Empty = off.
    pub overlord_switch: String,
    /// Take over a session another screen (a browser, a phone) holds: in
    /// that session, and in the overlay. Bound only while another screen
    /// holds it (tmux's `rlord-held` table). Empty = off.
    pub take: String,
    /// Agent sessions use your imported tmux profile (`rlord tmux import`),
    /// in that session only: `true` all of it (your prefix, bindings and
    /// status bar), `"keys"` only your keys and behaviour options with
    /// rlord's look, `false` none. Turn it on/off per session with
    /// `rlord tmux profile`.
    pub profile: ProfileMode,
    /// Mouse support in rlord's tmux server: clicks and the wheel reach
    /// the list, the overlay and agent panes (the wheel scrolls a pane's
    /// scrollback). With it on, selecting text by dragging needs Shift
    /// (Option in some macOS terminals). An imported profile's own `mouse`
    /// setting wins in agent sessions.
    pub mouse: bool,
    /// The colour of agent sessions' bar (rlord's own bar: no profile, or
    /// `profile = "keys"`): `"mix"` gives each session one of the tints,
    /// the same one every time; or one tint for all.
    pub bar_tint: BarTint,
    /// macOS: each `M-<letter>` key above is also bound to the character
    /// Option+letter types when the terminal doesn't send Option as Meta
    /// (`∂` for `M-d`, US layout; `keys::option_fallback`). `"auto"`: only
    /// while the Mac's keyboard layout is U.S. or ABC (elsewhere those are
    /// letters people type: ø, ß); `true`/`false` force it.
    pub option_chars: OptionChars,
    /// `RLORD_TMUX_PROFILE` (`default`, `keys` or `imported`) as the `rlord` that
    /// opened the list had it: a testing override that wins over the
    /// config and each session's own choice. Never read from or written
    /// to config.toml; the daemon sets it (`tmux.profile_mode`) and keeps
    /// it across reloads.
    #[serde(skip)]
    pub profile_env: Option<String>,
}

/// `[tmux] option_chars`: `"auto"`, `true` or `false`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OptionChars {
    /// On while the Mac's keyboard layout is U.S. or ABC
    /// (`keys::us_layout`); off when it can't tell.
    #[default]
    Auto,
    On,
    Off,
}

impl Serialize for OptionChars {
    fn serialize<S: serde::Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        match self {
            OptionChars::Auto => s.serialize_str("auto"),
            OptionChars::On => s.serialize_bool(true),
            OptionChars::Off => s.serialize_bool(false),
        }
    }
}

impl<'de> Deserialize<'de> for OptionChars {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        struct V;
        impl serde::de::Visitor<'_> for V {
            type Value = OptionChars;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("\"auto\", true or false")
            }
            fn visit_bool<E: serde::de::Error>(
                self,
                v: bool,
            ) -> std::result::Result<Self::Value, E> {
                Ok(if v { OptionChars::On } else { OptionChars::Off })
            }
            fn visit_str<E: serde::de::Error>(
                self,
                v: &str,
            ) -> std::result::Result<Self::Value, E> {
                match v {
                    "auto" => Ok(OptionChars::Auto),
                    _ => Err(E::invalid_value(serde::de::Unexpected::Str(v), &self)),
                }
            }
        }
        d.deserialize_any(V)
    }
}

/// The tint of rlord's agent session bar (`[tmux] bar_tint`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum BarTint {
    /// Each session its own, picked from its id (stable, nothing stored).
    #[default]
    Mix,
    Iris,
    Teal,
    Slate,
}

/// How much of the user's imported tmux profile an agent session gets
/// (`[tmux] profile`: `true`, `"keys"` or `false`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ProfileMode {
    /// None: rlord's own tmux.
    Off,
    /// The user's keys and behaviour options; rlord's look.
    Keys,
    /// All of it: keys, status bar, styles, light/dark theme hooks.
    #[default]
    Full,
}

impl Serialize for ProfileMode {
    fn serialize<S: serde::Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        match self {
            ProfileMode::Off => s.serialize_bool(false),
            ProfileMode::Keys => s.serialize_str("keys"),
            ProfileMode::Full => s.serialize_bool(true),
        }
    }
}

impl<'de> Deserialize<'de> for ProfileMode {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        struct V;
        impl serde::de::Visitor<'_> for V {
            type Value = ProfileMode;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("true, false or \"keys\"")
            }
            fn visit_bool<E: serde::de::Error>(
                self,
                v: bool,
            ) -> std::result::Result<Self::Value, E> {
                Ok(if v {
                    ProfileMode::Full
                } else {
                    ProfileMode::Off
                })
            }
            fn visit_str<E: serde::de::Error>(
                self,
                v: &str,
            ) -> std::result::Result<Self::Value, E> {
                match v {
                    "keys" => Ok(ProfileMode::Keys),
                    _ => Err(E::invalid_value(serde::de::Unexpected::Str(v), &self)),
                }
            }
        }
        d.deserialize_any(V)
    }
}

impl Default for TmuxKeys {
    fn default() -> Self {
        TmuxKeys {
            back: "M-d".into(),
            next: String::new(),
            prev: String::new(),
            overlord: "M-o".into(),
            overlord_switch: "M-s".into(),
            take: "M-t".into(),
            profile: ProfileMode::Full,
            mouse: true,
            bar_tint: BarTint::Mix,
            option_chars: OptionChars::Auto,
            profile_env: None,
        }
    }
}

impl TmuxKeys {
    /// (key, nav verb) pairs for every enabled binding.
    pub fn bindings(&self) -> Vec<(&str, &'static str)> {
        [
            (&self.back, "home"),
            (&self.next, "next"),
            (&self.prev, "prev"),
            (&self.overlord, "overlord"),
        ]
        .into_iter()
        .filter(|(k, _)| !k.trim().is_empty())
        .map(|(k, v)| (k.as_str(), v))
        .collect()
    }

    /// The tmux binding (`next`, `prev`, …) that also uses the overlay's
    /// `overlord_switch` key, if one does. One key would then do two jobs
    /// (in the overlay and out of it), so the switch key is off instead
    /// (and the daemon warns).
    pub fn switch_overlap(&self) -> Option<&'static str> {
        let k = self.overlord_switch.trim();
        if k.is_empty() {
            return None;
        }
        let k = key_norm(k);
        self.bindings()
            .into_iter()
            .find(|(b, _)| key_norm(b.trim()) == k)
            .map(|(_, verb)| verb)
    }

    /// `overlord_switch`, or "" (off) when a tmux binding takes it.
    pub fn switch_key(&self) -> &str {
        if self.switch_overlap().is_some() {
            ""
        } else {
            &self.overlord_switch
        }
    }

    /// Whether rlord's `M-` keys also answer to their Option characters
    /// (`option_chars`, macOS only; `"auto"` asks the keyboard layout,
    /// once per process).
    pub fn option_chars_on(&self) -> bool {
        cfg!(target_os = "macos")
            && match self.option_chars {
                OptionChars::On => true,
                OptionChars::Off => false,
                OptionChars::Auto => crate::keys::us_layout(),
            }
    }
}

/// A tmux key as tmux reads it: modifiers (`M-`, `C-`, `S-`) in any case,
/// the key itself as written (`m-s` is `M-s`; `M-S` is not).
fn key_norm(k: &str) -> String {
    let (mods, key) = match k.strip_suffix("--") {
        Some(m) => (format!("{m}-"), "-"),
        None => match k.rsplit_once('-') {
            Some((m, key)) if !key.is_empty() => (format!("{m}-"), key),
            _ => (String::new(), k),
        },
    };
    format!("{}{key}", mods.to_ascii_uppercase())
}

/// The overlord: the long-running session you talk to in order to drive
/// rlord itself (launch sessions, search, navigate, set views). One session
/// (one per agent, if the user switches to another agent's):
/// a strong model at medium effort, which does light work itself and sends
/// anything heavier to a subagent or a new session.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(from = "OverlordToml")]
pub struct OverlordConfig {
    /// Coding tool. Only `claude` today.
    pub agent: String,
    /// Its model. Empty = the agent's own default.
    pub model: String,
    /// Its effort level (`low`..`max`; empty = the agent's default).
    pub effort: String,
    /// Restart an idle overlord on a fresh conversation after this many
    /// minutes without activity (while you're not looking at it), so its
    /// context doesn't keep growing. 0 = never.
    pub fresh_after_mins: u64,
    /// Size of the overlord overlay in the TUI: `90%` of the screen, or a
    /// cell count.
    pub width: String,
    pub height: String,
    /// Ask the user before each `send_to_session` (the overlord typing into
    /// another session). Off by default: like rlord's other tools, it runs
    /// unasked.
    pub confirm_sends: bool,
}

impl OverlordConfig {
    /// The overlord's default (model, effort) on `agent`: a strong model at
    /// medium effort. Claude: Opus / medium. Codex: "" here, resolved from its
    /// catalog when the overlord is set up (`overlord::model_effort_for`), with
    /// `model_reasoning_effort = "medium"`. OpenCode: its default model; it has
    /// no effort to set.
    pub fn defaults_for(agent: &str) -> (&'static str, &'static str) {
        match agent.trim() {
            "claude" | "" => ("opus", "medium"),
            "codex" => ("", "medium"),
            _ => ("", ""),
        }
    }

    /// The effort levels offered for `agent` ("" = the agent's default);
    /// empty when it has none to set.
    pub fn efforts_for(agent: &str) -> &'static [&'static str] {
        match agent.trim() {
            "claude" | "" => &["low", "medium", "high", "max"],
            "codex" => &["low", "medium", "high"],
            _ => &[],
        }
    }
}

/// `[overlord]` as written, which may be from when the overlord was two
/// sessions (a fast front desk on `model` / `effort`, and a mastermind on
/// `mastermind_model` / `mastermind_effort`). The mastermind is the overlord
/// now, so its keys carry over; see `From<OverlordToml>`. The daemon moves
/// them onto the plain keys once (`fold_mastermind_keys_in`).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
struct OverlordToml {
    agent: Option<String>,
    model: Option<String>,
    effort: Option<String>,
    mastermind_model: Option<String>,
    mastermind_effort: Option<String>,
    fresh_after_mins: Option<u64>,
    mastermind_fresh_after_mins: Option<u64>,
    #[serde(alias = "popup_width")]
    width: Option<String>,
    #[serde(alias = "popup_height")]
    height: Option<String>,
    confirm_sends: Option<bool>,
}

impl From<OverlordToml> for OverlordConfig {
    /// What the user wrote wins; only the defaults changed. An old
    /// `mastermind_*` key wins over its plain counterpart, whatever that
    /// says: the mastermind's settings are what the migrated overlord
    /// already runs on (the plain keys were the removed front desk's).
    fn from(t: OverlordToml) -> Self {
        let agent = t.agent.unwrap_or_else(|| "claude".into());
        let (model_dflt, effort_dflt) = OverlordConfig::defaults_for(&agent);
        OverlordConfig {
            model: t
                .mastermind_model
                .or(t.model)
                .unwrap_or_else(|| model_dflt.into()),
            effort: t
                .mastermind_effort
                .or(t.effort)
                .unwrap_or_else(|| effort_dflt.into()),
            fresh_after_mins: t
                .mastermind_fresh_after_mins
                .or(t.fresh_after_mins)
                .unwrap_or(60),
            width: t.width.unwrap_or_else(|| "90%".into()),
            height: t.height.unwrap_or_else(|| "85%".into()),
            confirm_sends: t.confirm_sends.unwrap_or(false),
            agent,
        }
    }
}

/// The two-session overlord's keys and the overlord's own they become.
const MASTERMIND_KEYS: &[(&str, &str)] = &[
    ("mastermind_model", "model"),
    ("mastermind_effort", "effort"),
    ("mastermind_fresh_after_mins", "fresh_after_mins"),
];

/// Move the old `mastermind_*` keys in the config file at `path` onto the
/// overlord's own (`model`, `effort`, `fresh_after_mins`), replacing those,
/// so later edits to them take effect. Keeps the rest of the file as
/// written; writes only when something moved, and only if what loads is
/// unchanged. Returns the keys moved (none: nothing to do, or no file).
pub fn fold_mastermind_keys_in(path: &std::path::Path) -> Result<Vec<String>> {
    if !path.exists() {
        return Ok(Vec::new());
    }
    edit_config_at(path, |text| {
        Ok(match fold_mastermind_keys(text)? {
            Some((out, moved)) => (out, moved),
            None => (text.to_string(), Vec::new()),
        })
    })
}

/// `text` with the `mastermind_*` keys moved (see `fold_mastermind_keys_in`);
/// None when it has none.
fn fold_mastermind_keys(text: &str) -> Result<Option<(String, Vec<String>)>> {
    let mut doc: toml_edit::DocumentMut = text.parse().context("parsing config.toml")?;
    let has_old =
        |t: &dyn toml_edit::TableLike| MASTERMIND_KEYS.iter().any(|(o, _)| t.contains_key(o));
    if !doc
        .get("overlord")
        .and_then(|i| i.as_table_like())
        .is_some_and(has_old)
    {
        return Ok(None);
    }
    if let Some(t) = doc
        .get("overlord")
        .and_then(|i| i.as_inline_table())
        .cloned()
    {
        doc["overlord"] = toml_edit::Item::Table(t.into_table());
    }
    let table = doc["overlord"]
        .as_table_mut()
        .context("[overlord] isn't a table")?;
    let mut moved = Vec::new();
    for (old, new) in MASTERMIND_KEYS {
        let Some(mut v) = table.remove(old).and_then(|i| i.into_value().ok()) else {
            continue;
        };
        match table.get_mut(new).and_then(|i| i.as_value_mut()) {
            // Keep the line's own comment.
            Some(cur) => {
                *v.decor_mut() = cur.decor().clone();
                *cur = v;
            }
            None => table[new] = toml_edit::Item::Value(v),
        }
        moved.push(format!("{old} -> {new}"));
    }
    let out = doc.to_string();
    let before = toml::from_str::<Config>(text).context("config.toml doesn't load")?;
    let after = toml::from_str::<Config>(&out).context("the edited config doesn't load")?;
    let key = |c: &Config| {
        (
            c.overlord.model.clone(),
            c.overlord.effort.clone(),
            c.overlord.fresh_after_mins,
        )
    };
    if key(&before) != key(&after) {
        anyhow::bail!("moving the mastermind_* keys would change the overlord's settings");
    }
    Ok(Some((out, moved)))
}

impl Default for OverlordConfig {
    fn default() -> Self {
        OverlordToml::default().into()
    }
}

/// Defaults applied to every session created through rlord (TUI or CLI).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SessionDefaults {
    /// Coding tool new sessions run: `claude`, `codex` or `opencode`.
    pub agent: String,
    /// Model passed to Claude Code (`--model`). Empty = its own default.
    pub model: String,
    /// Choices offered by the model picker for Claude Code.
    pub models: Vec<String>,
    /// Model passed to Codex (`--model`). Empty = Codex's own default. (Its
    /// picker choices come from Codex's own model catalog.)
    pub codex_model: String,
    /// Model set on OpenCode sessions (`provider/model`). Empty = whatever
    /// OpenCode picks. (Its picker choices come from `opencode models`.)
    pub opencode_model: String,
    /// Create each new session in its own git worktree under `workspace_dir`.
    pub workspace: bool,
    /// Directory (relative to the repo root) that holds session worktrees.
    pub workspace_dir: String,
    /// Where a new session's new branch starts: "latest" (the default
    /// branch's newest commit, fetched; `latest.rs`) or "head" (the main
    /// checkout's HEAD, no fetch).
    pub base: String,
    /// Repo preselected in the new-session form. Empty = the current directory.
    pub default_repo: String,
    /// Where the user's repos live and new ones are created. Empty = not
    /// set (the code-folder form, through the overlord, sets it).
    pub code_dir: String,
    /// More folders for the repo finder to scan (to `repo_scan_depth`),
    /// besides the code folder, which it always scans (`scan_roots`).
    pub repo_roots: Vec<String>,
    pub repo_scan_depth: u8,
    /// Claude Code's renderer for rlord's sessions (`--settings
    /// {"tui": …}`): "default" draws inline, so tmux keeps the scrollback
    /// (copy-mode scrolling and search work); "fullscreen" keeps it inside
    /// Claude. "" leaves Claude's own setting.
    pub claude_tui: String,
    /// New Codex sessions run on Codex's shared background server (its
    /// daemon) instead of in the pane: the turn keeps going when the pane
    /// ends, and reopening attaches again. Off: in the pane
    /// (`--no-daemon`), as before.
    pub codex_daemon: bool,
}

impl Default for SessionDefaults {
    fn default() -> Self {
        SessionDefaults {
            agent: "claude".into(),
            model: "opus".into(),
            models: vec!["opus".into(), "sonnet".into(), "haiku".into()],
            codex_model: String::new(),
            opencode_model: String::new(),
            workspace: true,
            workspace_dir: ".worktrees".into(),
            base: "latest".into(),
            default_repo: String::new(),
            code_dir: String::new(),
            repo_roots: Vec::new(),
            repo_scan_depth: 3,
            claude_tui: "default".into(),
            codex_daemon: false,
        }
    }
}

impl SessionDefaults {
    /// `base = "head"`: new branches start at the main checkout's HEAD,
    /// with no fetch. Anything else is "latest".
    pub fn base_is_head(&self) -> bool {
        self.base.trim().eq_ignore_ascii_case("head")
    }

    /// Why `base` isn't one rlord knows ("latest" or "head"; taken as
    /// "latest"), if it isn't.
    pub fn base_problem(&self) -> Option<String> {
        let b = self.base.trim();
        (!b.eq_ignore_ascii_case("latest") && !b.eq_ignore_ascii_case("head")).then(|| {
            format!(
                "[session] base = {b:?} is neither \"latest\" nor \"head\": taken as \"latest\""
            )
        })
    }

    /// The default model for sessions of `agent` ("" = the agent's own).
    pub fn model_for(&self, agent: crate::agents::Agent) -> &str {
        match agent {
            crate::agents::Agent::Claude => &self.model,
            crate::agents::Agent::Codex => &self.codex_model,
            crate::agents::Agent::OpenCode => &self.opencode_model,
        }
    }

    /// The model picker's choices for `agent`.
    pub fn models_for(&self, agent: crate::agents::Agent) -> Vec<String> {
        match agent {
            crate::agents::Agent::Claude => self.models.clone(),
            crate::agents::Agent::Codex => {
                crate::agents::codex::models(&crate::agents::codex::home())
            }
            // (As last listed: see `install::list_models`.)
            crate::agents::Agent::OpenCode => crate::agents::opencode::models(),
        }
    }

    /// `default_repo` with `~` expanded; None when unset.
    pub fn default_repo_path(&self) -> Option<String> {
        let r = self.default_repo.trim();
        if r.is_empty() {
            return None;
        }
        Some(expand_tilde(r))
    }

    /// `code_dir` with `~` expanded; None when unset.
    pub fn code_dir_path(&self) -> Option<String> {
        let d = self.code_dir.trim();
        if d.is_empty() {
            return None;
        }
        Some(expand_tilde(d))
    }

    /// The folders the repo finder scans, as written: the code folder when
    /// one is set, then each `repo_roots` entry. Every folder the user
    /// names is scanned; one named twice (`~/ko` and `/Users/me/ko/`) once.
    pub fn scan_roots(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        let mut seen: Vec<String> = Vec::new();
        let named = std::iter::once(self.code_dir.as_str())
            .chain(self.repo_roots.iter().map(String::as_str));
        for r in named.map(str::trim).filter(|r| !r.is_empty()) {
            let e = expand_tilde(r);
            let e = match e.trim_end_matches('/') {
                "" => "/".to_string(),
                t => t.to_string(),
            };
            if !seen.contains(&e) {
                seen.push(e);
                out.push(r.to_string());
            }
        }
        out
    }

    /// `scan_roots`, except that with neither a code folder nor roots set
    /// the finder keeps scanning `~` until setup is done or skipped
    /// (`setup_pending`); after that it scans nothing.
    pub fn finder_roots(&self, setup_pending: bool) -> Vec<String> {
        let roots = self.scan_roots();
        if roots.is_empty() && setup_pending {
            return vec!["~".into()];
        }
        roots
    }
}

/// What `Config::set_code_dir` does with `[session] repo_roots`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RootsEdit {
    /// Leave the key as it is.
    Leave,
    /// Remove it: the finder scans only the code folder.
    Follow,
    /// Write these roots.
    Set(Vec<String>),
}

pub fn expand_tilde(p: &str) -> String {
    let Some(home) = std::env::var_os("HOME") else {
        return p.to_string();
    };
    let home = home.to_string_lossy();
    if p == "~" {
        return home.into_owned();
    }
    if let Some(rest) = p.strip_prefix("~/") {
        return format!("{home}/{rest}");
    }
    p.to_string()
}

/// A folder the user gave, as rlord keeps it: `~` expanded and a trailing
/// `/` trimmed. It must be absolute and not `/` itself. (A relative path
/// is the caller's to resolve first, e.g. against the CLI's folder.)
pub fn absolute_dir(p: &str) -> Result<String> {
    let raw = p.trim();
    let e = expand_tilde(raw);
    let bad =
        || anyhow::anyhow!("{raw:?}: give a full path, like ~/code (not a relative path, nor /)");
    if !std::path::Path::new(&e).is_absolute() {
        return Err(bad());
    }
    // Lexically: `.` dropped, `..` steps up (no disk access).
    let mut out = std::path::PathBuf::from("/");
    for c in std::path::Path::new(&e).components() {
        match c {
            std::path::Component::Normal(n) => out.push(n),
            std::path::Component::ParentDir => {
                out.pop();
            }
            _ => {}
        }
    }
    let t = out.to_string_lossy().into_owned();
    if t == "/" {
        return Err(bad());
    }
    Ok(t)
}

/// `repo_roots` name a folder besides the code folder (so there is a
/// choice to make about them). Compared as `absolute_dir` keeps folders:
/// `~` expanded, a trailing `/` trimmed.
pub fn roots_beyond_code_dir(roots: &[String], code_dir: &str) -> bool {
    let norm = |p: &str| {
        absolute_dir(p).unwrap_or_else(|_| expand_tilde(p.trim()).trim_end_matches('/').to_string())
    };
    let code = norm(code_dir);
    roots
        .iter()
        .filter(|r| !r.trim().is_empty())
        .any(|r| norm(r) != code)
}

/// The inverse of `expand_tilde`: a path under `$HOME` is written `~/...`.
pub fn contract_tilde(p: &str) -> String {
    match std::env::var_os("HOME") {
        Some(home) => contract_tilde_in(p, &home.to_string_lossy()),
        None => p.to_string(),
    }
}

/// `contract_tilde` against a given home.
pub fn contract_tilde_in(p: &str, home: &str) -> String {
    let home = home.trim_end_matches('/');
    if home.is_empty() {
        return p.to_string();
    }
    if p == home {
        return "~".into();
    }
    match p.strip_prefix(home).and_then(|r| r.strip_prefix('/')) {
        Some(rest) => format!("~/{rest}"),
        None => p.to_string(),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub layout: Layout,
    /// Width of the session list in `side` layout, percent of the terminal:
    /// the least it gets (it borrows from the preview when that is too
    /// narrow for its core columns).
    pub list_width_pct: u16,
    /// How often the pane preview re-captures, in milliseconds.
    pub preview_refresh_ms: u64,
    /// Digits 1–9 attach straight to the Nth listed session.
    pub jump_digits: bool,
    /// Least height of the details pane under the preview (rows); it
    /// takes three fifths of the column when that is more.
    pub details_height: u16,
    /// What the list's Usage column shows (and the usage sort sorts by):
    /// turns, tokens or context (% of the context window).
    pub usage: crate::usage::UsageMetric,
    /// Color theme: a family (follows the system's light/dark mode) or one
    /// variant. See `rlord_core::themes`.
    pub theme: String,
    pub session: SessionDefaults,
    pub overlord: OverlordConfig,
    pub keys: Keys,
    pub tmux: TmuxKeys,
    pub archive: ArchiveConfig,
    pub update: UpdateConfig,
    pub limits: LimitsConfig,
    pub web: WebConfig,
    pub remote: RemoteConfig,
    pub mac: MacConfig,
    /// The session list: its dividers (`[list.dividers]`).
    pub list: crate::dividers::ListConfig,
}

/// The Mac app (`apps/macos`). Read by `rlord web url --json`, which the
/// app runs: the app reads no config file itself.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct MacConfig {
    /// A key, anywhere in macOS, that brings the app's window forward:
    /// modifiers and one key joined by `+` (`ctrl+opt+o`; `ctrl`, `opt`
    /// or `alt`, `cmd`, `shift`; a letter, digit, `f1`–`f20` or `space`),
    /// at least one of ctrl, opt or cmd. "" = none. The app checks it: a
    /// key it can't use is logged and leaves no hotkey.
    pub hotkey: String,
}

impl MacConfig {
    pub const DEFAULT_HOTKEY: &str = "ctrl+opt+o";
}

impl Default for MacConfig {
    fn default() -> Self {
        MacConfig {
            hotkey: Self::DEFAULT_HOTKEY.into(),
        }
    }
}

/// The opt-in web UI (the `rlord-web` plugin). Read by the daemon, which
/// starts the plugin, and by the plugin, which listens.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct WebConfig {
    /// Start the plugin when the daemon starts (else the first `rlord web`
    /// starts it for that daemon run). Installing doesn't set it.
    pub enabled: bool,
    /// Its port, on 127.0.0.1 only; 0 = any free port. Fixed by default:
    /// the browser keeps the token per origin, and the origin includes the
    /// port.
    pub port: u16,
    /// Where the overlord's UI commands (go to a session, show the list,
    /// open a form) land when both a terminal and a web page are open.
    pub ui_target: UiTarget,
    /// The desktop page's own keys, which work anywhere on the page (a pane
    /// included) as `[tmux]`'s do in a terminal. The list's spelling
    /// (`alt-k`); empty = off. The TUI has no equivalent of these three:
    /// its launcher is the list's `[keys] command`, and `[tmux] next` /
    /// `prev` step through the list in order.
    /// The switcher: go to a session or run a command by typing.
    pub switcher: String,
    /// Back to the session the page showed before this one.
    pub previous_session: String,
    /// The next session waiting on you (needs you, then your turn).
    pub next_waiting: String,
}

/// `[web] ui_target`: which screen gets the overlord's UI commands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum UiTarget {
    /// The one the user did something on last.
    #[default]
    Auto,
    /// The terminal whenever one is attached (else the web page).
    Terminal,
    /// The web page whenever one is open (else the terminal).
    Web,
}

pub const DEFAULT_WEB_PORT: u16 = 47811;

impl Default for WebConfig {
    fn default() -> Self {
        WebConfig {
            enabled: false,
            port: DEFAULT_WEB_PORT,
            ui_target: UiTarget::Auto,
            switcher: "alt-k".into(),
            previous_session: "alt-l".into(),
            next_waiting: "alt-j".into(),
        }
    }
}

/// Remote access through one pinned relay (`rlord relay setup`). Read by
/// the daemon (to start the plugin) and by `rlord-web`, which alone holds
/// the keys and dials out. Nothing dials out unless `enabled`, a pin is set
/// and there is a paired device or an open pairing.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct RemoteConfig {
    /// true: rlord-web keeps a connection to the relay below.
    pub enabled: bool,
    /// The relay's origin, `https://relay.example.com` (set by `rlord relay
    /// setup`). There is no default relay.
    pub relay: String,
    /// The relay's key fingerprint, base64url (same command).
    pub relay_key: String,
    /// An extra root certificate (PEM) for a relay with a private CA.
    pub ca_file: String,
    /// A device unused for this many days is revoked; 0 = never.
    pub device_expiry_days: u32,
}

impl RemoteConfig {
    pub const DEFAULT_DEVICE_EXPIRY_DAYS: u32 = 90;
}

impl Default for RemoteConfig {
    fn default() -> Self {
        RemoteConfig {
            enabled: false,
            relay: String::new(),
            relay_key: String::new(),
            ca_file: String::new(),
            device_expiry_days: Self::DEFAULT_DEVICE_EXPIRY_DAYS,
        }
    }
}

/// Sessions stopped by a usage limit.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct LimitsConfig {
    /// What a session is sent when it is resumed after its limit resets
    /// (`resume_after_limit`, only when asked for).
    pub resume_message: String,
    /// Resume every session stopped on a usage limit by itself, as if
    /// `resume_after_limit` had been asked for it. None: not chosen yet
    /// (off; rlord asks the user once, at the first limit or in setup).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auto_resume: Option<bool>,
}

impl LimitsConfig {
    /// Whether rlord resumes limited sessions by itself: only when the
    /// user said so.
    pub fn auto_resume_on(&self) -> bool {
        self.auto_resume == Some(true)
    }

    /// What a resume sends: `resume_message`, "continue" when blank.
    pub fn message(&self) -> String {
        let m = self.resume_message.trim();
        if m.is_empty() { "continue" } else { m }.to_string()
    }
}

impl Default for LimitsConfig {
    fn default() -> Self {
        LimitsConfig {
            resume_message: "continue".into(),
            auto_resume: None,
        }
    }
}

/// `rlord update`: which releases it installs; the check (every four hours) for a new
/// one (the list's "available" notice).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct UpdateConfig {
    /// `stable` (X.Y.Z, every platform) or `dev`: the newest release of
    /// either kind, development builds (X.Y.Z-dev.N, macOS only) included.
    pub channel: String,
    /// Look for a new release on GitHub every four hours (the daemon). False:
    /// never, no notice.
    pub check: bool,
}

impl Default for UpdateConfig {
    fn default() -> Self {
        UpdateConfig {
            channel: "stable".into(),
            check: true,
        }
    }
}

/// Archiving: a summary of what the session did, made once.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ArchiveConfig {
    /// Make a summary when a session is archived (in the background).
    pub summary: bool,
    /// The model that writes a Claude Code session's: a cheap one is plenty.
    pub summary_model: String,
    /// The model that writes a Codex session's (a session's own agent
    /// summarizes it). Empty = Codex's default.
    pub codex_summary_model: String,
    /// The model that writes an OpenCode session's when it is summarized
    /// from excerpts (`provider/model`; empty = OpenCode's default). A
    /// conversation that fits is summarized by the session's own model.
    pub opencode_summary_model: String,
    /// A conversation bigger than this (tokens) is summarized from excerpts
    /// instead of in full.
    pub summary_max_tokens: u64,
}

impl Default for ArchiveConfig {
    fn default() -> Self {
        ArchiveConfig {
            summary: true,
            summary_model: "haiku".into(),
            codex_summary_model: String::new(),
            opencode_summary_model: String::new(),
            summary_max_tokens: 150_000,
        }
    }
}

impl Default for Config {
    fn default() -> Self {
        Config {
            layout: Layout::Side,
            list_width_pct: 50,
            preview_refresh_ms: 500,
            jump_digits: true,
            details_height: 12,
            usage: Default::default(),
            theme: "rlord".into(),
            session: SessionDefaults::default(),
            overlord: OverlordConfig::default(),
            keys: Keys::default(),
            tmux: TmuxKeys::default(),
            archive: ArchiveConfig::default(),
            update: UpdateConfig::default(),
            limits: LimitsConfig::default(),
            web: WebConfig::default(),
            remote: RemoteConfig::default(),
            mac: MacConfig::default(),
            list: Default::default(),
        }
    }
}

impl Config {
    /// Load the user config; a missing file is the default config, a
    /// malformed one is an error (never silently ignored).
    pub fn load() -> Result<Self> {
        Self::load_at(&paths::config_path())
    }

    /// `load` from the file at `path`.
    pub fn load_at(path: &std::path::Path) -> Result<Self> {
        match std::fs::read_to_string(path) {
            Ok(s) => toml::from_str(&s).with_context(|| format!("parsing {}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Config::default()),
            Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
        }
    }

    /// Set one string value (`[section] field = value`) in the user's config
    /// file, keeping everything else in it as written: comments, order,
    /// other values. The result must still load, or nothing is written.
    pub fn set_value(section: &str, field: &str, value: &str) -> Result<()> {
        edit_config_at(&paths::config_path(), |text| {
            Ok((set_in(text, section, field, value)?, ()))
        })
    }

    /// Set `[section] field` to a boolean, keeping the rest of the file as
    /// written.
    pub fn set_bool(section: &str, field: &str, value: bool) -> Result<()> {
        edit_config_at(&paths::config_path(), |text| {
            let v = toml_edit::Value::from(value);
            Ok((set_item_in(text, &[section], field, v)?, ()))
        })
    }

    /// Save the overlord's agent, model and effort (the setup dialog's
    /// choice) under `[overlord]`, keeping the rest of the file as written.
    /// Keys from the two-session overlord (`mastermind_model`,
    /// `mastermind_effort`) are dropped: the values chosen here replace them.
    pub fn set_overlord(agent: &str, model: &str, effort: &str) -> Result<()> {
        edit_config_at(&paths::config_path(), |text| {
            Ok((set_overlord_in(text, agent, model, effort)?, ()))
        })
    }

    /// Save the code folder (`[session] code_dir`, as given: write it with
    /// `~`) and do what `roots` says with `repo_roots`, keeping the rest of
    /// the file as written. The result must load with exactly that, or
    /// nothing is written. Returns the file's path.
    pub fn set_code_dir(code_dir: &str, roots: RootsEdit) -> Result<std::path::PathBuf> {
        Self::set_code_dir_at(&paths::config_path(), code_dir, roots)
    }

    /// `set_code_dir` on the config file at `path`.
    pub fn set_code_dir_at(
        path: &std::path::Path,
        code_dir: &str,
        roots: RootsEdit,
    ) -> Result<std::path::PathBuf> {
        Self::set_setup_at(path, code_dir, roots, None)
    }

    /// `set_code_dir_at`, and `[limits] auto_resume` when given (the setup
    /// form's answer), in one edit and one write.
    pub fn set_setup_at(
        path: &std::path::Path,
        code_dir: &str,
        roots: RootsEdit,
        auto_resume: Option<bool>,
    ) -> Result<std::path::PathBuf> {
        edit_config_at(path, |text| {
            let mut out = set_code_dir_in(text, code_dir, &roots)?;
            if let Some(on) = auto_resume {
                out = auto_resume_in(&out, on)?;
            }
            Ok((out, ()))
        })?;
        Ok(path.to_path_buf())
    }

    /// Save `[limits] auto_resume` (the user's answer to rlord's one-time
    /// question) in the config file at `path`, keeping the rest of it as
    /// written. The result must load with exactly that, or nothing is
    /// written.
    pub fn set_auto_resume_at(path: &std::path::Path, on: bool) -> Result<()> {
        edit_config_at(path, |text| Ok((auto_resume_in(text, on)?, ())))
    }

    /// Change the list's dividers (`[list.dividers]`) in the config file at
    /// `path` as `edit` says, keeping the rest of it as written. The
    /// result must load with exactly that, or nothing is written. Returns
    /// the dividers as they load now.
    pub fn set_dividers_at(
        path: &std::path::Path,
        edit: &DividerEdit,
    ) -> Result<crate::dividers::DividerConfig> {
        edit_config_at(path, |text| dividers_in(text, edit))
    }

    /// `rlord config init`: write the commented template to `path`, under
    /// the writers' lock (`edit_config_at`); refused when a file is there.
    pub fn init_at(path: &std::path::Path) -> Result<()> {
        edit_config_at(path, |_| {
            if path.exists() {
                anyhow::bail!("{} already exists", path.display());
            }
            Ok((DEFAULT_TOML.to_string(), ()))
        })
    }

    /// Commented template written by `rlord config init`; equals the defaults.
    pub fn default_toml() -> String {
        DEFAULT_TOML.to_string()
    }
}

/// A change to `[list.dividers]`: a sort's breakpoints (all of them
/// replaced, or some added and removed against what the file has now), the
/// on/off switch, or both.
#[derive(Debug, Clone, Default)]
pub struct DividerEdit {
    pub sort: Option<crate::db::SortMode>,
    pub thresholds: Option<Vec<crate::dividers::Breakpoint>>,
    pub add: Vec<crate::dividers::Breakpoint>,
    pub remove: Vec<crate::dividers::Breakpoint>,
    pub enabled: Option<bool>,
}

impl DividerEdit {
    /// It changes a sort's list.
    pub fn sets_points(&self) -> bool {
        self.thresholds.is_some() || !self.add.is_empty() || !self.remove.is_empty()
    }
}

/// `text` with `edit` made in `[list.dividers]` (see
/// `Config::set_dividers_at`), and the dividers it loads with.
fn dividers_in(text: &str, edit: &DividerEdit) -> Result<(String, crate::dividers::DividerConfig)> {
    let before = toml::from_str::<Config>(text).context("config.toml doesn't load")?;
    let mut want = before.list.dividers.clone();
    let mut doc: toml_edit::DocumentMut = text.parse().context("parsing config.toml")?;
    let table = table_at(&mut doc, &["list", "dividers"])?;
    if let Some(on) = edit.enabled {
        set_value_in(table, "enabled", toml_edit::Value::from(on));
        want.enabled = on;
    }
    if edit.sets_points() {
        let sort = edit.sort.context("which sort's dividers?")?;
        let key = crate::dividers::key(sort)
            .with_context(|| format!("the {} sort has no dividers", sort.title()))?;
        // Added and removed against the file as it is now (another writer
        // may have changed it since the caller looked).
        let mut list = edit.thresholds.clone().unwrap_or_else(|| want.points(sort));
        list.extend(edit.add.iter().cloned());
        list.retain(|b| !edit.remove.iter().any(|r| r.same(b)));
        want.set_points(sort, list).map_err(anyhow::Error::msg)?;
        let mut arr = toml_edit::Array::new();
        for t in want.points(sort) {
            arr.push(t.to_string());
        }
        set_value_in(table, key, toml_edit::Value::Array(arr));
    }
    let out = doc.to_string();
    let c = toml::from_str::<Config>(&out).context("the edited config doesn't load")?;
    if c.list.dividers != want {
        anyhow::bail!("the dividers didn't take in config.toml");
    }
    Ok((out, c.list.dividers))
}

/// `text` with `[limits] auto_resume = on`, checked to load with it.
fn auto_resume_in(text: &str, on: bool) -> Result<String> {
    let out = set_item_in(text, &["limits"], "auto_resume", toml_edit::Value::from(on))?;
    let c = toml::from_str::<Config>(&out).context("the edited config doesn't load")?;
    if c.limits.auto_resume != Some(on) {
        anyhow::bail!("auto_resume didn't take in config.toml");
    }
    Ok(out)
}

/// Read, edit and write the config file at `path` (a missing one reads
/// as empty) under an exclusive lock on `config.toml.lock` beside it
/// (`flock`): every writer of config.toml, in the daemon or the list, goes
/// through here, so two never lose each other's change. `edit` returns the
/// new text (checked to load) and what to hand back; the file is written
/// only when the text changed.
pub fn edit_config_at<T>(
    path: &std::path::Path,
    edit: impl FnOnce(&str) -> Result<(String, T)>,
) -> Result<T> {
    let _lock = lock_config(path)?;
    let text = match std::fs::read_to_string(path) {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
    };
    let (out, r) = edit(&text)?;
    if out != text {
        write_config(path, &out)?;
    }
    Ok(r)
}

/// Where the writers' lock for the config file at `path` lives: rlord's
/// runtime folder, named by a hash of the path with its folder resolved
/// (the same before and after the file exists, so the first write and the
/// next share it), so every writer of that file shares it and nothing is
/// added beside the file (a dotfiles repo's, through a symlink).
pub fn config_lock_path(path: &std::path::Path) -> std::path::PathBuf {
    let real = match (path.parent(), path.file_name()) {
        (Some(dir), Some(name)) => std::fs::canonicalize(dir)
            .map(|d| d.join(name))
            .unwrap_or_else(|_| path.to_path_buf()),
        _ => path.to_path_buf(),
    };
    // FNV-1a, 64 bits: the same in every build (the list and the daemon
    // must agree).
    let h = real
        .as_os_str()
        .as_encoded_bytes()
        .iter()
        .fold(0xcbf2_9ce4_8422_2325u64, |h, b| {
            (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3)
        });
    paths::runtime_dir().join(format!("config-{h:016x}.lock"))
}

/// The writers' lock (`config_lock_path`), held (`flock`, exclusive)
/// until dropped.
fn lock_config(path: &std::path::Path) -> Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    use std::os::unix::io::AsRawFd;
    let lock = config_lock_path(path);
    if let Some(dir) = lock.parent() {
        crate::private::dir(dir)?;
    }
    let f = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .open(&lock)
        .with_context(|| format!("opening {}", lock.display()))?;
    // SAFETY: `flock` on a descriptor this function owns (`f`, open until
    // it is dropped, which releases the lock).
    if unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX) } != 0 {
        return Err(std::io::Error::last_os_error())
            .with_context(|| format!("locking {}", lock.display()));
    }
    Ok(f)
}

/// Write the config file's new text (already checked to load).
fn write_config(path: &std::path::Path, out: &str) -> Result<()> {
    if let Some(dir) = path.parent() {
        crate::private::dir(dir)?;
    }
    // A symlinked config (a dotfiles repo) is written where it points.
    let path = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    // (A tmp name of its own: two writers never share one.)
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = path.with_extension(format!("toml.{}.{n}.tmp", std::process::id()));
    let written = std::fs::write(&tmp, out).and_then(|()| {
        // Keep the file's own permissions (a 0600 config stays 0600).
        if let Ok(m) = std::fs::metadata(&path) {
            let _ = std::fs::set_permissions(&tmp, m.permissions());
        }
        std::fs::rename(&tmp, &path)
    });
    if written.is_err() {
        // (No tmp file left behind by a write that failed.)
        let _ = std::fs::remove_file(&tmp);
    }
    written.with_context(|| format!("writing {}", path.display()))
}

/// `text` with the overlord's agent, model and effort set, and the old
/// two-session keys they replace removed (see `Config::set_overlord`).
fn set_overlord_in(text: &str, agent: &str, model: &str, effort: &str) -> Result<String> {
    let mut out = text.to_string();
    for (field, value) in [("agent", agent), ("model", model), ("effort", effort)] {
        out = set_in(&out, "overlord", field, value)?;
    }
    let mut doc: toml_edit::DocumentMut = out.parse().context("parsing the edited config")?;
    if let Some(t) = doc["overlord"].as_table_mut() {
        t.remove("mastermind_model");
        t.remove("mastermind_effort");
    }
    let out = doc.to_string();
    let c = toml::from_str::<Config>(&out).context("the edited config doesn't load")?;
    // What was chosen is what loads (nothing left over outranks it).
    if (
        c.overlord.agent.as_str(),
        c.overlord.model.as_str(),
        c.overlord.effort.as_str(),
    ) != (agent, model, effort)
    {
        anyhow::bail!("the overlord's settings didn't take in config.toml");
    }
    Ok(out)
}

/// `text` with the code folder set and `repo_roots` edited (see
/// `Config::set_code_dir`).
fn set_code_dir_in(text: &str, code_dir: &str, roots: &RootsEdit) -> Result<String> {
    let before = toml::from_str::<Config>(text).context("config.toml doesn't load")?;
    let out = set_in(text, "session", "code_dir", code_dir)?;
    let mut doc: toml_edit::DocumentMut = out.parse().context("parsing the edited config")?;
    let table = doc["session"]
        .as_table_mut()
        .context("[session] isn't a table")?;
    match roots {
        RootsEdit::Leave => {}
        RootsEdit::Follow => {
            table.remove("repo_roots");
        }
        RootsEdit::Set(list) => {
            let mut arr = toml_edit::Array::new();
            for r in list {
                arr.push(r.as_str());
            }
            set_value_in(table, "repo_roots", toml_edit::Value::Array(arr));
        }
    }
    let out = doc.to_string();
    let c = toml::from_str::<Config>(&out).context("the edited config doesn't load")?;
    let want_roots = match roots {
        RootsEdit::Leave => before.session.repo_roots.clone(),
        RootsEdit::Follow => Vec::new(),
        RootsEdit::Set(list) => list.clone(),
    };
    if c.session.code_dir != code_dir || c.session.repo_roots != want_roots {
        anyhow::bail!("the code folder didn't take in config.toml");
    }
    Ok(out)
}

/// `text` with `[section] field = value` set (see `Config::set_value`).
fn set_in(text: &str, section: &str, field: &str, value: &str) -> Result<String> {
    set_item_in(text, &[section], field, toml_edit::Value::from(value))
}

/// `text` with `[section] field = value` set, any TOML value.
fn set_item_in(text: &str, path: &[&str], field: &str, value: toml_edit::Value) -> Result<String> {
    let mut doc: toml_edit::DocumentMut = text
        .parse()
        .with_context(|| format!("parsing {}", paths::config_path().display()))?;
    set_value_in(table_at(&mut doc, path)?, field, value);
    let out = doc.to_string();
    toml::from_str::<Config>(&out).context("the edited config doesn't load")?;
    Ok(out)
}

/// The table at `path` (`["list", "dividers"]` is `[list.dividers]`),
/// made as needed. An inline table on the way (`keys = { … }`) becomes a
/// table with the same values; a table made only to hold the next one is
/// implicit, so no empty `[list]` line is written.
fn table_at<'a>(
    doc: &'a mut toml_edit::DocumentMut,
    path: &[&str],
) -> Result<&'a mut toml_edit::Table> {
    let mut table = doc.as_table_mut();
    for (i, key) in path.iter().enumerate() {
        if let Some(t) = table.get(key).and_then(|i| i.as_inline_table()).cloned() {
            let mut t = t.into_table();
            // (Only holding the next table: no header line of its own.)
            t.set_implicit(i + 1 < path.len());
            table[key] = toml_edit::Item::Table(t);
        }
        if !table.contains_table(key) {
            let mut t = toml_edit::Table::new();
            t.set_implicit(i + 1 < path.len());
            table[key] = toml_edit::Item::Table(t);
        }
        table = table[key]
            .as_table_mut()
            .with_context(|| format!("[{}] isn't a table", path[..=i].join(".")))?;
    }
    Ok(table)
}

/// `table[field] = value`, keeping the line's own comment when the key is
/// there.
fn set_value_in(table: &mut toml_edit::Table, field: &str, value: toml_edit::Value) {
    match table.get_mut(field).and_then(|i| i.as_value_mut()) {
        Some(v) => {
            let decor = v.decor().clone();
            *v = value;
            *v.decor_mut() = decor;
        }
        None => table[field] = toml_edit::Item::Value(value),
    }
}

const DEFAULT_TOML: &str = r##"# Robot Overlord configuration. Every key is optional.

# "side": session list left, live preview right.  "stack": list above preview.
layout = "side"
list_width_pct = 50
preview_refresh_ms = 500
jump_digits = true      # 1-9 attach to the Nth listed session
details_height = 12     # least rows for the details pane under the preview
                        # (it takes 3/5 of the column when that is more)
usage = "turns"         # the list's Usage column: "turns" (prompts you typed),
                        # "tokens", or "context" (% of the context window)

# Color theme. A family follows your system's light/dark mode:
#   rlord, catppuccin, tokyonight, gruvbox, solarized
# or pin one variant: rlord-dark, rlord-light, catppuccin-mocha,
# catppuccin-latte, tokyonight-night, tokyonight-day, gruvbox-dark,
# gruvbox-light, solarized-dark, solarized-light, nord, dracula.
# The named themes need a truecolor terminal (kitty, iTerm2, Ghostty, WezTerm).
theme = "rlord"

# Defaults for every session you create (TUI form or `rlord new`).
[session]
agent = "claude"                # what new sessions run: "claude", "codex"
                                # or "opencode"
model = "opus"                  # Claude Code's --model; "" = its default
models = ["opus", "sonnet", "haiku"]   # model picker choices (Claude Code)
codex_model = ""                # Codex's --model; "" = its default (the
                                # picker offers Codex's own model list)
opencode_model = ""             # OpenCode's model, as provider/model; "" =
                                # its default (the picker: `opencode models`)
workspace = true                # each session gets its own git worktree...
workspace_dir = ".worktrees"    # ...under <repo>/.worktrees/<branch>
base = "latest"                 # a new branch starts at the default branch's
                                # newest commit, fetched; "head": at the main
                                # checkout's HEAD, no fetch
default_repo = ""               # e.g. "~/src/myrepo"; "" = current directory
code_dir = ""                   # where your repos live and new ones go, e.g.
                                # "~/code" (rlord suggests one on first run)
# repo_roots = ["~/work"]       # more folders the repo finder looks in (it
                                # always looks in code_dir)
repo_scan_depth = 3             # ...and how deep (hidden and heavy dirs skipped;
                                # also other disks, and on macOS the folders that
                                # raise a privacy prompt)
claude_tui = "default"          # Claude's renderer here: "default" (inline: tmux
                                # scrollback and copy-mode search work),
                                # "fullscreen", or "" for Claude's own setting
codex_daemon = false            # new Codex sessions run on Codex's shared
                                # background server: the turn goes on when
                                # the pane ends (false: in the pane)

# The overlord: a long-running session you talk to in order to drive rlord —
# launch sessions, search, jump around, set the list's sort/filter. It gets
# rlord's MCP tools; add your own standing instructions in
# ~/.config/robot-overlord/overlord.md.
# One session (Alt-O; Option-O on a Mac): a strong model at medium effort.
# Each agent can have its own, with one active: switch in the overlay's top
# row (or Alt-S there), or `rlord overlord switch <agent>`. `agent` here is
# the first one's; `model` and `effort` apply to the overlord on `agent`.
# It does light work itself (look-ups, small edits, short answers) and sends
# anything heavier to a subagent or a new session.
[overlord]
agent = "claude"
model = "opus"
effort = "medium"
fresh_after_mins = 60   # fresh conversation after this idle; 0 = never
width = "90%"           # size of the overlord overlay in the TUI
height = "85%"          # (percent of the screen, or a cell count)
confirm_sends = false   # ask you before it types into another session

# Easiest: ask your overlord to change a key (or `:keys` in the list). It
# opens the key screen, which tests that the key reaches rlord and checks it
# against your tmux, shell and Claude Code before saving it here.
#
# TUI keys. A character ("q", "R"), a named key ("enter", "esc", "tab", "up",
# "down", "space", "backspace", "f1".."f12"), optionally "ctrl-"/"alt-" prefixed.
[keys]
quit = "Q"              # Shift-Q, then confirm; plain q just shows a hint
up = "k"
down = "j"
top = "g"
bottom = "G"
attach = "enter"
new = "n"               # new session: describe it, the overlord launches it
fork = "f"              # fork the selected session: a copy of its conversation
restart = "r"
stop = "S"              # Shift-S: stops the agent, keeps the session listed
archive = "x"
unarchive = "u"
rename = "R"
pin = "p"
toggle_archived = "a"
sort = "o"
reverse_sort = "O"
usage = "U"             # Usage column: turns -> tokens -> context (remembered)
dividers = "-"          # the list's dividers: where the lines go ([list.dividers])
filter = "/"
toggle_log = "l"
describe = "D"          # edit the description
notes = "E"             # edit notes in $EDITOR
overlord = "M-o"        # show/hide the overlord (same as Alt-O everywhere)
switch_tab = "tab"      # sessions tab (flat list) <-> groups tab (sessions by tag)
sessions_tab = "H"      # step left:  sessions tab <- group list <- inside a group
groups_tab = "L"        # step right: sessions tab -> group list -> inside a group
tags = "#"              # edit the selected session's tags (tags are the groups)
cancel = "esc"
help = "?"              # cheat sheet: every key, and what to ask the overlord
command = ":"           # command launcher (keys, sort, log, archived, …)

# Keys bound in rlord's own tmux server (tmux key syntax), so they work from
# inside any agent pane. rlord runs a private tmux (`tmux -L rlord`, no status
# bar, no prefix): these are the only keys it binds, and your own tmux is
# never touched. Set a key to "" to disable it, except `back`: rlord won't
# start without a way back to the list.
# (On macOS make Option send Alt — kitty: `macos_option_as_alt both`.)
[tmux]
back = "M-d"    # back to the rlord TUI (or detach if you attached from outside tmux)
next = ""       # e.g. "M-g"
prev = ""       # e.g. "M-p"
overlord = "M-o" # from any pane: the overlord over it
overlord_switch = "M-s" # in the overlay: the next agent's overlord
                        # (not the same key as back/next/prev/overlord)
take = "M-t"     # take over a session a browser or phone controls
profile = true   # agent sessions use your tmux (after `rlord tmux import`);
                 # "keys": only your keys, with rlord's look
mouse = true     # click and scroll in the list, the overlay and agent panes
                 # (drag-select then needs Shift; Option in some macOS
                 # terminals). An imported profile's own setting wins in
                 # agent sessions.
bar_tint = "mix" # agent sessions' bar: "iris", "teal", "slate", or "mix"
                 # (each session one of them, the same one every time)
option_chars = "auto" # macOS: an Alt key (M-d) also works as the character
                      # Option types without Option as Meta (∂). "auto": only
                      # on a U.S. or ABC keyboard layout; true/false force it.

# Archiving a session writes a short summary of what it did (once, in the
# background, on a cheap model), shown and searched with archived sessions.
# A session's own agent writes it.
[archive]
summary = true
summary_model = "haiku"         # for Claude Code sessions
codex_summary_model = ""        # for Codex sessions; "" = Codex's default
opencode_summary_model = ""     # for OpenCode sessions too big to summarize
                                # in full (those that fit use their own model)
summary_max_tokens = 150000   # bigger conversations: summarized from excerpts

# `rlord update`: "stable" releases, or "dev" for the newest of any kind
# (development builds, macOS only, included). Every four hours the daemon asks
# GitHub for the newest release on that channel; the list's header and
# every session bar say when one is out. check = false turns that off.
[update]
channel = "stable"
check = true

# A session stopped by a usage limit shows "limited until <time>". Ask the
# overlord (or `rlord resume-after-limit`) to pick it up when the limit
# resets: it is sent this message then, if nobody touched it meanwhile.
# auto_resume = true picks up every limited session that way by itself;
# false never does. Unset, rlord asks you once (at the first limit).
[limits]
resume_message = "continue"
# auto_resume = false

# The web UI: an opt-in plugin (`rlord web install`), on 127.0.0.1 only.
# `rlord web` starts it for the daemon's run; enabled = true starts it with
# the daemon. Its link carries a token: `rlord web url`.
[web]
enabled = false
port = 47811     # fixed: the browser keeps the token per address (0 = any)
# Where the overlord shows things (a session, the list, a form) when a
# terminal and the web page are both open: "auto" (the one you used
# last), "terminal" or "web".
ui_target = "auto"
# The desktop page's own keys, anywhere on it (a pane included; the
# terminal has none of these). "" turns one off.
switcher = "alt-k"            # go to a session or run a command by typing
previous_session = "alt-l"    # back to the session you were in before
next_waiting = "alt-j"        # the next session waiting on you

# Remote access: your devices reach this machine through one relay you
# pick, end-to-end encrypted (the relay sees only ciphertext). Needs the web
# plugin. `rlord relay setup <relay address>` sets the first three;
# `rlord relay pair` adds a device. Nothing dials out until then.
[remote]
enabled = false        # true: rlord-web keeps a connection to the relay below
relay = ""             # https://relay.example.com (set by `rlord relay setup`)
relay_key = ""         # the relay's key fingerprint, base64url (same command)
ca_file = ""           # extra root certificate (PEM) for a private relay
device_expiry_days = 90   # a device unused this long is unpaired (0 = never)

# The Mac app (rlord.app).
[mac]
# Brings its window forward from any app: modifiers and one key joined by
# "+" (ctrl, opt, cmd, shift; a letter, digit, f1-f20 or space). "" turns
# it off. While another app is in front the key is the app's, not that
# app's (ctrl+opt+o is Emacs's C-M-o there).
hotkey = "ctrl+opt+o"
# The session list's dividers: a dashed line where its rows get older than
# a time, for the sorts by time ("older than 24 hours"). Times like "30m",
# "4h", "24h", "3d", "1w"; several per sort make several lines, each shown
# only with rows on both sides of it. In the list, `-` (or a click on a
# line) opens their settings; the overlord can set them too.
[list.dividers]
enabled = true
activity = ["24h", "1w"]  # sorted by last message (the default sort)
user = ["24h", "1w"]      # by last prompt
state = []                # by status change
created = []              # by when it was created
usage = []                # by usage, while the Usage column shows context %:
                          # how full, e.g. ["70%"] ("70% full or less")
"##;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bool_is_written_as_one() {
        let t = "[web]\nenabled = true   # mine\nport = 47900\n";
        let out = set_item_in(t, &["web"], "enabled", toml_edit::Value::from(false)).unwrap();
        assert_eq!(out, "[web]\nenabled = false   # mine\nport = 47900\n");
        let c: Config = toml::from_str(&out).unwrap();
        assert!(!c.web.enabled);
        assert_eq!(c.web.port, 47900);
    }

    #[test]
    fn auto_resume_is_unset_true_or_false() {
        let load = |t: &str| toml::from_str::<Config>(t).unwrap().limits;
        let unset = load("[limits]\nresume_message = \"go\"\n");
        assert_eq!(unset.auto_resume, None);
        assert!(!unset.auto_resume_on());
        assert_eq!(load("").auto_resume, None);
        let on = load("[limits]\nauto_resume = true\n");
        assert_eq!(on.auto_resume, Some(true));
        assert!(on.auto_resume_on());
        let off = load("[limits]\nauto_resume = false\n");
        assert_eq!(off.auto_resume, Some(false));
        assert!(!off.auto_resume_on());
        assert!(toml::from_str::<Config>("[limits]\nauto_resume = \"yes\"\n").is_err());
    }

    #[test]
    fn auto_resume_is_saved_keeping_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(
            &path,
            "# mine\n[limits]\nresume_message = \"go on\"  # here\n",
        )
        .unwrap();
        Config::set_auto_resume_at(&path, true).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("# mine") && text.contains("# here"), "{text}");
        let c = Config::load_at(&path).unwrap();
        assert_eq!(c.limits.auto_resume, Some(true));
        assert_eq!(c.limits.resume_message, "go on");
        Config::set_auto_resume_at(&path, false).unwrap();
        assert_eq!(
            Config::load_at(&path).unwrap().limits.auto_resume,
            Some(false)
        );
        // No file yet: one with only that.
        let fresh = dir.path().join("new.toml");
        Config::set_auto_resume_at(&fresh, true).unwrap();
        assert_eq!(
            Config::load_at(&fresh).unwrap().limits.auto_resume,
            Some(true)
        );
    }

    #[test]
    fn set_in_keeps_the_file_as_written() {
        let t = "# mine\n[tmux]\nback = \"M-d\"   # home\nnext = \"\"\n";
        let out = set_in(t, "tmux", "back", "M-h").unwrap();
        assert_eq!(
            out,
            "# mine\n[tmux]\nback = \"M-h\"   # home\nnext = \"\"\n"
        );
        let out = set_in("", "keys", "help", "F1").unwrap();
        assert!(out.contains("[keys]") && out.contains("help = \"F1\""));
        // Commented-out template sections gain a real table.
        let out = set_in(&Config::default_toml(), "tmux", "next", "M-g").unwrap();
        let c: Config = toml::from_str(&out).unwrap();
        assert_eq!(c.tmux.next, "M-g");
        assert_eq!(c.tmux.back, "M-d");
        assert!(set_in(t, "keys", "quit", "x").is_ok());
        // An inline table keeps its values.
        let out = set_in(
            "keys = { quit = \"x\", new = \"a\" }\n",
            "keys",
            "help",
            "F1",
        )
        .unwrap();
        let c: Config = toml::from_str(&out).unwrap();
        assert_eq!(
            (
                c.keys.quit.as_str(),
                c.keys.new.as_str(),
                c.keys.help.as_str()
            ),
            ("x", "a", "F1")
        );
    }

    #[test]
    fn tilde_expansion() {
        std::env::set_var("HOME", "/h");
        assert_eq!(expand_tilde("~"), "/h");
        assert_eq!(expand_tilde("~/src"), "/h/src");
        assert_eq!(expand_tilde("/abs"), "/abs");
        assert_eq!(expand_tilde("~user"), "~user");
    }

    #[test]
    fn template_parses_to_defaults() {
        let c: Config = toml::from_str(&Config::default_toml()).unwrap();
        assert_eq!(c.keys.quit, Keys::default().quit);
        assert_eq!(c.tmux.back, "M-d");
        assert_eq!(c.layout, Layout::Side);
        assert_eq!(c.preview_refresh_ms, 500);
        assert!(c.session.workspace);
        assert_eq!(c.session.workspace_dir, ".worktrees");
        assert_eq!(c.session.base, "latest");
        assert!(!c.session.base_is_head());
        assert_eq!(c.session.base_problem(), None);
        let mut s = c.session.clone();
        s.base = "Head".into();
        assert!(s.base_is_head() && s.base_problem().is_none());
        s.base = "lastest".into();
        assert!(!s.base_is_head());
        assert!(s.base_problem().unwrap().contains("lastest"));
        assert_eq!(c.overlord.model, "opus");
        assert_eq!(c.overlord.effort, "medium");
        assert_eq!(c.overlord.fresh_after_mins, 60);
        assert_eq!(c.tmux.overlord, "M-o");
        assert_eq!(c.keys.overlord, "M-o");
        assert_eq!(c.session.code_dir, "");
        assert!(c.session.scan_roots().is_empty());
        assert!(!c.web.enabled);
        assert_eq!(c.web.port, 47811);
        assert_eq!(c.remote, RemoteConfig::default());
        assert_eq!(c.mac.hotkey, "ctrl+opt+o");
        assert_eq!(c.mac, MacConfig::default());
        assert_eq!(c.keys.dividers, "-");
        assert_eq!(c.list, crate::dividers::ListConfig::default());
    }

    #[test]
    fn the_mac_hotkey_can_be_turned_off() {
        let c: Config = toml::from_str("[mac]\nhotkey = \"\"\n").unwrap();
        assert_eq!(c.mac.hotkey, "");
        let c: Config = toml::from_str("").unwrap();
        assert_eq!(c.mac.hotkey, MacConfig::DEFAULT_HOTKEY);
    }

    #[test]
    fn web_section_reads_and_defaults() {
        let c: Config = toml::from_str("[web]\nenabled = true\n").unwrap();
        assert!(c.web.enabled);
        assert_eq!(c.web.port, DEFAULT_WEB_PORT);
        let c: Config = toml::from_str("[web]\nport = 0\n").unwrap();
        assert!(!c.web.enabled);
        assert_eq!(c.web.port, 0);
        assert!(toml::from_str::<Config>("[web]\nport = 70000\n").is_err());
        assert_eq!(c.web.ui_target, UiTarget::Auto);
        let c: Config = toml::from_str("[web]\nui_target = \"web\"\n").unwrap();
        assert_eq!(c.web.ui_target, UiTarget::Web);
        assert!(toml::from_str::<Config>("[web]\nui_target = \"both\"\n").is_err());
    }

    /// Writers at once, through the lock, each keep the other's change; no
    /// tmp file is left; the lock file sits beside the config.
    #[test]
    fn concurrent_writers_never_lose_a_change() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::thread::scope(|s| {
            for i in 0..8 {
                let path = &path;
                s.spawn(move || {
                    edit_config_at(path, |text| {
                        // (Slow between read and write: a race would show.)
                        std::thread::sleep(std::time::Duration::from_millis(5));
                        Ok((set_in(text, "session", &format!("k{i}"), "v")?, ()))
                    })
                    .unwrap()
                });
            }
        });
        let text = std::fs::read_to_string(&path).unwrap();
        for i in 0..8 {
            assert!(text.contains(&format!("k{i} = \"v\"")), "{text}");
        }
        let mut names: Vec<String> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(names, ["config.toml"], "nothing beside the file");
        // The lock is in rlord's runtime folder, one per file, the same
        // before the file exists and through a symlinked folder.
        let lock = config_lock_path(&path);
        assert!(lock.starts_with(paths::runtime_dir()), "{}", lock.display());
        let fresh = dir.path().join("fresh.toml");
        let before = config_lock_path(&fresh);
        std::fs::write(&fresh, "").unwrap();
        assert_eq!(config_lock_path(&fresh), before);
        let linked = tempfile::tempdir().unwrap();
        let link = linked.path().join("cfg");
        std::os::unix::fs::symlink(dir.path(), &link).unwrap();
        assert_eq!(config_lock_path(&link.join("config.toml")), lock);
        assert_ne!(config_lock_path(&dir.path().join("other.toml")), lock);
        // A write that fails leaves no tmp file.
        let ro = dir.path().join("ro");
        std::fs::create_dir(&ro).unwrap();
        let target = ro.join("config.toml");
        std::fs::create_dir(&target).unwrap(); // (a folder: rename fails)
        assert!(write_config(&target, "x = 1").is_err());
        let left: Vec<_> = std::fs::read_dir(&ro).unwrap().collect();
        assert_eq!(left.len(), 1, "only the folder");
    }

    /// `rlord config init` writes the template under the same lock, and
    /// never over a file that is there.
    #[test]
    fn init_writes_the_template_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        Config::init_at(&path).unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            Config::default_toml()
        );
        std::fs::write(&path, "").unwrap();
        assert!(Config::init_at(&path).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "");
    }

    #[test]
    fn dividers_are_saved_keeping_the_file() {
        use crate::db::SortMode;
        use crate::dividers::{Breakpoint, Threshold};
        let t = |s: &str| Threshold::parse(s).unwrap();
        let edit = |sort: Option<SortMode>, list: &[&str], enabled| DividerEdit {
            sort,
            thresholds: sort.map(|m| {
                list.iter()
                    .map(|s| {
                        Breakpoint::parse_for(m, s).unwrap_or_else(|_| Breakpoint::Age(t("1h")))
                    })
                    .collect()
            }),
            enabled,
            ..Default::default()
        };
        // A file without the section: it is added, nothing else moves, and
        // no empty `[list]` line is written.
        let text = "# mine\ntheme = \"nord\"   # dark\n\n[keys]\nquit = \"Q\"\n";
        let (out, c) =
            dividers_in(text, &edit(Some(SortMode::Activity), &["1w", "24h"], None)).unwrap();
        assert!(out.starts_with(text), "{out}");
        assert!(
            out.contains("[list.dividers]\nactivity = [\"24h\", \"1w\"]"),
            "{out}"
        );
        assert!(!out.contains("[list]\n"), "{out}");
        assert_eq!(c.activity, [t("24h"), t("1w")]);
        // Then another sort and the switch: the first edit stays, with the
        // comment on its line.
        let mine = out.replace(
            "activity = [\"24h\", \"1w\"]",
            "activity = [\"24h\", \"1w\"] # two",
        );
        let (out, c) =
            dividers_in(&mine, &edit(Some(SortMode::User), &["4h"], Some(false))).unwrap();
        assert!(out.contains("activity = [\"24h\", \"1w\"] # two"), "{out}");
        assert!(
            out.contains("user = [\"4h\"]") && out.contains("enabled = false"),
            "{out}"
        );
        assert!(!c.enabled && c.user == [t("4h")]);
        // An inline table is made a table with the same values.
        let (out, c) = dividers_in(
            "list = { dividers = { created = [\"3d\"] } }\n",
            &edit(None, &[], Some(true)),
        )
        .unwrap();
        assert!(out.contains("[list.dividers]"), "{out}");
        assert!(!out.contains("[list]"), "no empty [list] header: {out}");
        assert_eq!(c.created, [t("3d")]);
        // A sort with no dividers, or thresholds without a sort: refused.
        assert!(dividers_in("", &edit(Some(SortMode::Name), &["1h"], None)).is_err());
        let no_sort = DividerEdit {
            thresholds: Some(vec![Breakpoint::Age(t("1h"))]),
            ..Default::default()
        };
        assert!(dividers_in("", &no_sort).is_err());
        // Clearing a sort's list writes `[]`.
        let (out, c) = dividers_in("", &edit(Some(SortMode::Activity), &[], None)).unwrap();
        assert!(out.contains("activity = []"), "{out}");
        assert!(c.activity.is_empty());
        // Written to a file (a missing one is made), and read back the same.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let got =
            Config::set_dividers_at(&path, &edit(Some(SortMode::State), &["30m"], None)).unwrap();
        assert_eq!(Config::load_at(&path).unwrap().list.dividers, got);
        assert_eq!(got.state, [t("30m")]);
        // Usage takes percentages; a time there is refused.
        let (out, c) =
            dividers_in("", &edit(Some(SortMode::Usage), &["80%", "70%"], None)).unwrap();
        assert!(out.contains("usage = [\"70%\", \"80%\"]"), "{out}");
        assert_eq!(c.usage.len(), 2);
        let bad = DividerEdit {
            sort: Some(SortMode::Usage),
            thresholds: Some(vec![Breakpoint::Age(t("1h"))]),
            ..Default::default()
        };
        assert!(dividers_in("", &bad).is_err());
        // Added and removed against the file as it is: 1d removes 24h.
        let file = "[list.dividers]\nactivity = [\"24h\", \"3d\"]\n";
        let delta = DividerEdit {
            sort: Some(SortMode::Activity),
            add: vec![Breakpoint::Age(t("1h")), Breakpoint::Age(t("3d"))],
            remove: vec![Breakpoint::Age(t("1d"))],
            ..Default::default()
        };
        let (_, c) = dividers_in(file, &delta).unwrap();
        assert_eq!(c.activity, [t("1h"), t("3d")]);
    }

    #[test]
    fn scan_roots_follow_the_code_folder() {
        let s = |t: &str| toml::from_str::<Config>(t).unwrap().session;
        // Unset: nothing, unless setup is still pending (then `~`).
        assert!(s("").scan_roots().is_empty());
        assert_eq!(s("").finder_roots(true), ["~"]);
        assert!(s("").finder_roots(false).is_empty());
        assert_eq!(s("").code_dir_path(), None);
        // The code folder only.
        let c = s("[session]\ncode_dir = \"~/ko\"\n");
        assert_eq!(c.scan_roots(), ["~/ko"]);
        assert_eq!(c.finder_roots(true), ["~/ko"]);
        // Roots are added to the code folder; the old template's `["~"]`
        // still loads.
        let c = s("[session]\ncode_dir = \"~/ko\"\nrepo_roots = [\"~\"]\n");
        assert_eq!(c.scan_roots(), ["~/ko", "~"]);
        // Roots only: those.
        assert_eq!(s("[session]\nrepo_roots = [\"/a\"]\n").scan_roots(), ["/a"]);
        // The same folder twice (spelled two ways): once.
        let mut d = SessionDefaults {
            code_dir: "/c".into(),
            repo_roots: vec!["/c/".into(), "/d".into(), "/d".into()],
            ..Default::default()
        };
        assert_eq!(d.scan_roots(), ["/c", "/d"]);
        d.code_dir = String::new();
        assert_eq!(d.scan_roots(), ["/c/", "/d"]);
        // `[]` reads as unset.
        let c = s("[session]\ncode_dir = \"/c\"\nrepo_roots = []\n");
        assert_eq!(c.scan_roots(), ["/c"]);
    }

    #[test]
    fn roots_beyond_the_code_folder() {
        let v = |r: &[&str]| r.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(!roots_beyond_code_dir(&v(&["/c/"]), "/c"));
        assert!(!roots_beyond_code_dir(&v(&["/c", " "]), "/c/"));
        assert!(!roots_beyond_code_dir(&[], "/c"));
        assert!(roots_beyond_code_dir(&v(&["/c", "/d"]), "/c"));
        assert!(roots_beyond_code_dir(&v(&["/d"]), ""));
    }

    #[test]
    fn absolute_dirs() {
        assert_eq!(absolute_dir(" /a/b/ ").unwrap(), "/a/b");
        assert_eq!(absolute_dir("/a/./b/../c").unwrap(), "/a/c");
        assert!(absolute_dir("/a/..").is_err());
        assert!(absolute_dir("/").is_err());
        assert!(absolute_dir("//").is_err());
        assert!(absolute_dir("").is_err());
        assert!(absolute_dir("rel/x").is_err());
        assert!(absolute_dir("~user/x").is_err());
        // (`~` itself expands to $HOME, which is absolute when set.)
        if std::env::var_os("HOME").is_some_and(|h| h.to_string_lossy().starts_with('/')) {
            assert!(absolute_dir("~/x").unwrap().ends_with("/x"));
        }
    }

    /// `[tmux] profile`: the old bools still read, plus `"keys"`; and each
    /// writes back as it reads.
    #[test]
    fn tmux_profile_reads_bool_or_keys() {
        let read = |v: &str| toml::from_str::<Config>(&format!("[tmux]\nprofile = {v}\n"));
        assert_eq!(read("true").unwrap().tmux.profile, ProfileMode::Full);
        assert_eq!(read("false").unwrap().tmux.profile, ProfileMode::Off);
        assert_eq!(read("\"keys\"").unwrap().tmux.profile, ProfileMode::Keys);
        let e = read("\"look\"").unwrap_err().to_string();
        assert!(e.contains("\"keys\""), "{e}");
        assert!(read("3").is_err());
        assert_eq!(Config::default().tmux.profile, ProfileMode::Full);
        for (m, toml) in [
            (ProfileMode::Off, "false"),
            (ProfileMode::Keys, "\"keys\""),
            (ProfileMode::Full, "true"),
        ] {
            assert_eq!(read(toml).unwrap().tmux.profile, m);
            let mut c = Config::default();
            c.tmux.profile = m;
            let back: Config = toml::from_str(&toml::to_string(&c).unwrap()).unwrap();
            assert_eq!(back.tmux.profile, m);
        }
    }

    #[test]
    fn tilde_contraction() {
        assert_eq!(contract_tilde_in("/h", "/h"), "~");
        assert_eq!(contract_tilde_in("/h/ko", "/h/"), "~/ko");
        assert_eq!(contract_tilde_in("/hx/ko", "/h"), "/hx/ko");
        assert_eq!(contract_tilde_in("/abs", ""), "/abs");
    }

    #[test]
    fn code_dir_is_saved_and_repo_roots_edited() {
        let t = "# mine\n[session]\nagent = \"codex\"   # me\nrepo_roots = [\"~\"]   # all\n";
        // Follow: the key goes; the rest stays as written.
        let out = set_code_dir_in(t, "~/ko", &RootsEdit::Follow).unwrap();
        assert!(out.starts_with("# mine\n") && out.contains("# me"), "{out}");
        assert!(!out.contains("repo_roots"), "{out}");
        let c: Config = toml::from_str(&out).unwrap();
        assert_eq!(c.session.code_dir, "~/ko");
        assert_eq!(c.session.scan_roots(), ["~/ko"]);
        // Leave: an explicit `["~"]` stays.
        let out = set_code_dir_in(t, "~/ko", &RootsEdit::Leave).unwrap();
        let c: Config = toml::from_str(&out).unwrap();
        assert_eq!(c.session.scan_roots(), ["~/ko", "~"]);
        // Set: an array, keeping the line's comment.
        let set = RootsEdit::Set(vec!["~/ko".into(), "~/proj".into()]);
        let out = set_code_dir_in(t, "~/ko", &set).unwrap();
        assert!(out.contains("# all"), "{out}");
        let c: Config = toml::from_str(&out).unwrap();
        assert_eq!(c.session.scan_roots(), ["~/ko", "~/proj"]);
        // An empty file gains the section.
        let out = set_code_dir_in("", "/c", &RootsEdit::Follow).unwrap();
        assert_eq!(
            toml::from_str::<Config>(&out).unwrap().session.code_dir,
            "/c"
        );
        // The template too (its `repo_roots` is commented out).
        let out = set_code_dir_in(&Config::default_toml(), "~/code", &RootsEdit::Follow).unwrap();
        let c: Config = toml::from_str(&out).unwrap();
        assert_eq!(c.session.scan_roots(), ["~/code"]);
        // A file that doesn't load: nothing.
        assert!(set_code_dir_in(
            "[session]\nrepo_scan_depth = \"x\"\n",
            "/c",
            &RootsEdit::Leave
        )
        .is_err());
        // On disk, at a given path.
        let dir = std::env::temp_dir().join(format!("rlord-codedir-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("config.toml");
        Config::set_code_dir_at(&p, "/c", RootsEdit::Follow).unwrap();
        assert!(std::fs::read_to_string(&p)
            .unwrap()
            .contains("code_dir = \"/c\""));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn partial_config_fills_defaults_and_disables_keys() {
        let c: Config =
            toml::from_str("layout = \"stack\"\n[tmux]\nback = \"\"\n[keys]\nquit = \"Q\"\n")
                .unwrap();
        assert_eq!(c.layout, Layout::Stack);
        assert_eq!(c.keys.quit, "Q");
        assert_eq!(c.keys.attach, "enter");
        // back disabled, next/prev off by default; the overlord remains
        assert_eq!(c.tmux.bindings(), [("M-o", "overlord")]);
        assert_eq!(c.tmux.switch_overlap(), None);
        assert_eq!(c.tmux.switch_key(), "M-s");
        let mut t = c.tmux.clone();
        t.prev = "M-s".into();
        assert_eq!(t.switch_overlap(), Some("prev"));
        assert_eq!(t.switch_key(), "");
        // Modifiers in any case are the same key; the key's own case is not.
        t.prev = "m-s".into();
        assert_eq!(t.switch_overlap(), Some("prev"));
        t.prev = "M-S".into();
        assert_eq!(t.switch_overlap(), None);
        assert_eq!(key_norm("c-m--"), "C-M--");
        assert_eq!(key_norm("enter"), "enter");
    }

    /// A config from the two-seat overlord: the mastermind's keys become
    /// the overlord's; what the user set for the overlord itself wins.
    #[test]
    fn old_overlord_keys_map_onto_the_one_overlord() {
        let o = |t: &str| toml::from_str::<Config>(t).unwrap().overlord;
        // Nothing set: the new defaults.
        let d = o("");
        assert_eq!((d.model.as_str(), d.effort.as_str()), ("opus", "medium"));
        // The old template, as written: the mastermind carries over.
        let t = o("[overlord]\nmodel = \"sonnet\"\neffort = \"low\"\n\
                   mastermind_model = \"opus\"\nmastermind_effort = \"medium\"\n\
                   mastermind_fresh_after_mins = 30\n");
        assert_eq!((t.model.as_str(), t.effort.as_str()), ("opus", "medium"));
        assert_eq!(t.fresh_after_mins, 30);
        // Only the old keys.
        let m = o("[overlord]\nmastermind_model = \"fable\"\nmastermind_effort = \"high\"\n");
        assert_eq!((m.model.as_str(), m.effort.as_str()), ("fable", "high"));
        // An old key wins over the plain one, whatever that says: it is
        // what the migrated overlord runs on.
        let e = o("[overlord]\nmodel = \"haiku\"\neffort = \"max\"\n\
                   mastermind_model = \"opus\"\nmastermind_effort = \"medium\"\n\
                   fresh_after_mins = 0\nmastermind_fresh_after_mins = 30\n");
        assert_eq!((e.model.as_str(), e.effort.as_str()), ("opus", "medium"));
        assert_eq!(e.fresh_after_mins, 30);
        // On its own, sonnet is a choice.
        assert_eq!(o("[overlord]\nmodel = \"sonnet\"\n").model, "sonnet");
        // Another agent: its own defaults; an old tmux key is ignored.
        let c = o("[overlord]\nagent = \"codex\"\n[tmux]\nmastermind = \"M-m\"\n");
        assert_eq!((c.model.as_str(), c.effort.as_str()), ("", "medium"));
        assert_eq!(OverlordConfig::defaults_for("opencode"), ("", ""));
        assert!(OverlordConfig::efforts_for("opencode").is_empty());
    }

    /// The daemon moves the old keys onto the plain ones once; after that,
    /// editing `model` / `effort` takes effect.
    #[test]
    fn mastermind_keys_are_folded_in_once() {
        let old = "# mine\n[overlord]\nmodel = \"sonnet\"   # front desk\neffort = \"low\"\n\
                   mastermind_model = \"opus\"\nmastermind_effort = \"medium\"\n\
                   mastermind_fresh_after_mins = 30\nwidth = \"80%\"\n";
        let (out, moved) = fold_mastermind_keys(old).unwrap().expect("keys moved");
        assert_eq!(moved.len(), 3);
        assert!(!out.contains("mastermind"), "{out}");
        assert!(
            out.starts_with("# mine\n") && out.contains("# front desk"),
            "{out}"
        );
        let c: Config = toml::from_str(&out).unwrap();
        assert_eq!(
            (c.overlord.model.as_str(), c.overlord.effort.as_str()),
            ("opus", "medium")
        );
        assert_eq!(
            (c.overlord.fresh_after_mins, c.overlord.width.as_str()),
            (30, "80%")
        );
        // Nothing left to move.
        assert!(fold_mastermind_keys(&out).unwrap().is_none());
        assert!(fold_mastermind_keys("").unwrap().is_none());
        // Afterwards an edit to `model` takes.
        let edited = set_in(&out, "overlord", "model", "sonnet").unwrap();
        assert_eq!(
            toml::from_str::<Config>(&edited).unwrap().overlord.model,
            "sonnet"
        );
        // Only an old key, no plain one: it is added.
        let (out, _) = fold_mastermind_keys("[overlord]\nmastermind_effort = \"high\"\n")
            .unwrap()
            .unwrap();
        assert_eq!(
            toml::from_str::<Config>(&out).unwrap().overlord.effort,
            "high"
        );
        // On disk: written in place; a missing file is nothing to do.
        let dir = std::env::temp_dir().join(format!("rlord-fold-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("config.toml");
        assert!(fold_mastermind_keys_in(&p).unwrap().is_empty());
        std::fs::write(&p, old).unwrap();
        assert_eq!(fold_mastermind_keys_in(&p).unwrap().len(), 3);
        assert!(!std::fs::read_to_string(&p).unwrap().contains("mastermind"));
        assert!(fold_mastermind_keys_in(&p).unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The setup dialog's choice is what loads afterwards, whatever old
    /// keys the file had; the rest of the file stays as written.
    #[test]
    fn the_overlords_choice_is_saved_over_old_keys() {
        let old = "# mine\n[overlord]\nmodel = \"sonnet\"   # front desk\neffort = \"low\"\n\
                   mastermind_model = \"opus\"\nmastermind_effort = \"medium\"\nwidth = \"80%\"\n";
        // Low, picked over the medium that carried over: it must stick.
        let out = set_overlord_in(old, "claude", "opus", "low").unwrap();
        let c: Config = toml::from_str(&out).unwrap();
        assert_eq!(
            (c.overlord.model.as_str(), c.overlord.effort.as_str()),
            ("opus", "low")
        );
        assert_eq!(c.overlord.width, "80%");
        assert!(out.starts_with("# mine\n") && out.contains("# front desk"));
        assert!(!out.contains("mastermind"));
        // An empty file gains the section.
        let out = set_overlord_in("", "claude", "sonnet", "").unwrap();
        let c: Config = toml::from_str(&out).unwrap();
        assert_eq!(
            (c.overlord.model.as_str(), c.overlord.effort.as_str()),
            ("sonnet", "")
        );
    }
}
