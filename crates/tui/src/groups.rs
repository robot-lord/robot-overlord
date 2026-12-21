//! The list's two tabs and the always-visible filter bar.
//!
//! - **Sessions** — the flat list.
//! - **Groups** — tags are the groups. A column of groups (each tag with its
//!   session count, then "untagged") beside the sessions in the selected
//!   one. A session with several tags is in several groups. `←`/`→` move
//!   between the column and the sessions; nothing is hidden or nested.
//!
//! Both tabs show the same filter and sort, spelled out on the filter bar.

use super::*;
use ratatui::widgets::{List, ListItem};

/// What Esc does in the list (`App::esc_target`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum EscTarget {
    GroupList,
    Conversation,
    Filter,
    LeaveArchived,
    Nothing,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Tab {
    Sessions,
    Groups,
}

impl Tab {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Tab::Sessions => "sessions",
            Tab::Groups => "groups",
        }
    }
}

/// The "untagged" pseudo-group (tags are never empty).
pub(crate) const UNTAGGED: &str = "";

pub(crate) fn tags_of(s: &Value) -> Vec<&str> {
    s["tags"]
        .as_array()
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default()
}

/// Groups over `sessions`: (tag, count). The user's favourites first, in
/// their order (`order`), then the rest, most sessions first, then
/// "untagged" last when there are any. Favourites with no sessions here
/// aren't shown (they keep their place for when they have some).
pub(crate) fn group_list(sessions: &[Value], order: &[String]) -> Vec<(String, usize)> {
    let mut counts: std::collections::BTreeMap<&str, usize> = Default::default();
    let mut untagged = 0;
    for s in sessions {
        let tags = tags_of(s);
        if tags.is_empty() {
            untagged += 1;
        }
        for t in tags {
            *counts.entry(t).or_default() += 1;
        }
    }
    let mut v: Vec<(String, usize)> = counts
        .into_iter()
        .map(|(t, n)| (t.to_string(), n))
        .collect();
    let rank = |t: &str| order.iter().position(|o| o == t).unwrap_or(usize::MAX);
    v.sort_by(|a, b| {
        rank(&a.0)
            .cmp(&rank(&b.0))
            .then_with(|| b.1.cmp(&a.1))
            .then_with(|| a.0.cmp(&b.0))
    });
    if untagged > 0 {
        v.push((UNTAGGED.to_string(), untagged));
    }
    v
}

pub(crate) fn in_group(s: &Value, group: &str) -> bool {
    let tags = tags_of(s);
    if group == UNTAGGED {
        tags.is_empty()
    } else {
        tags.contains(&group)
    }
}

pub(crate) fn group_label(g: &str) -> String {
    if g == UNTAGGED {
        "untagged".into()
    } else {
        format!("#{g}")
    }
}

impl App {
    /// Rebuild the groups column from `all` and show the selected group's
    /// sessions (keeping the group selected by name across refreshes).
    pub(crate) fn regroup(&mut self) {
        self.groups = group_list(&self.all, &self.group_order);
        let idx = self
            .group_sel
            .as_ref()
            .and_then(|g| self.groups.iter().position(|(t, _)| t == g))
            .unwrap_or(0)
            .min(self.groups.len().saturating_sub(1));
        self.group_state.select(if self.groups.is_empty() {
            None
        } else {
            Some(idx)
        });
        self.group_sel = self.groups.get(idx).map(|(t, _)| t.clone());
        self.sessions = match &self.group_sel {
            Some(g) => self
                .all
                .iter()
                .filter(|s| in_group(s, g))
                .cloned()
                .collect(),
            None => vec![],
        };
    }

    pub(crate) fn switch_tab(&mut self, tab: Tab) {
        if self.tab != tab {
            self.tab = tab;
            self.group_focus = tab == Tab::Groups;
            self.table.select(Some(0));
            self.dirty = true;
        }
    }

    pub(crate) fn is_favourite(&self, g: &str) -> bool {
        self.group_order.iter().any(|o| o == g)
    }

    /// `p` on the group list: add the highlighted group to the favourites
    /// (at the end) or take it out.
    fn toggle_favourite(&mut self) {
        let Some(g) = self.group_sel.clone().filter(|g| g != UNTAGGED) else {
            self.status_line = "untagged can't be a favourite".into();
            return;
        };
        let mut order = self.group_order.clone();
        if self.is_favourite(&g) {
            order.retain(|o| *o != g);
            self.status_line = format!("#{g} is no longer a favourite");
        } else {
            order.push(g.clone());
            self.status_line = format!("#{g} is a favourite (J/K to reorder)");
        }
        self.save_group_order(order);
    }

    /// `K`/`J` on a favourite: move it up or down among the favourites.
    fn move_favourite(&mut self, delta: isize) {
        let Some(g) = self.group_sel.clone() else {
            return;
        };
        let mut order = self.group_order.clone();
        let Some(i) = order.iter().position(|o| *o == g) else {
            self.status_line = format!(
                "{} first makes it a favourite",
                self.keys.label(Action::Pin)
            );
            return;
        };
        let j = (i as isize + delta).clamp(0, order.len() as isize - 1) as usize;
        order.swap(i, j);
        self.save_group_order(order);
    }

    fn save_group_order(&mut self, order: Vec<String>) {
        if let Some(v) = self.call_for(
            "reorder the favourite groups",
            None,
            "tag.order",
            json!({"order": order}),
        ) {
            self.group_order = v["order"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
        }
        self.regroup();
    }

    /// Move the selected group by `delta` (clamped).
    pub(crate) fn move_group(&mut self, delta: isize) {
        if self.groups.is_empty() {
            return;
        }
        let i = self.group_state.selected().unwrap_or(0) as isize + delta;
        let i = i.clamp(0, self.groups.len() as isize - 1) as usize;
        self.group_sel = Some(self.groups[i].0.clone());
        self.regroup();
        self.table.select(if self.sessions.is_empty() {
            None
        } else {
            Some(0)
        });
        self.preview_soon();
    }

    /// Keys that mean something different on the groups tab. Returns true
    /// when the key was handled here.
    pub(crate) fn handle_groups_key(&mut self, k: &KeyEvent, action: Option<Action>) -> bool {
        if self.tab != Tab::Groups {
            return false;
        }
        match k.code {
            KeyCode::Left => {
                self.group_focus = true;
                return true;
            }
            // `l` mirrors `h`: into the highlighted group (on the group list
            // it means that, not the log toggle it is elsewhere).
            KeyCode::Right | KeyCode::Char('l') if self.group_focus => {
                self.group_focus = self.sessions.is_empty();
                return true;
            }
            // Inside a group: esc, h or ← go back to the group list. (`h`
            // only while it isn't bound to something else.)
            KeyCode::Char('h') if !self.group_focus && action.is_none() => {
                self.group_focus = true;
                return true;
            }
            _ if action == Some(Action::Cancel) && self.esc_target() == EscTarget::GroupList => {
                self.group_focus = true;
                return true;
            }
            _ => {}
        }
        if !self.group_focus {
            return false;
        }
        match action {
            Some(Action::Down) => self.move_group(1),
            Some(Action::Up) => self.move_group(-1),
            Some(Action::Top) => self.move_group(-(self.groups.len() as isize)),
            Some(Action::Bottom) => self.move_group(self.groups.len() as isize),
            // Enter opens the group: focus moves to its sessions.
            Some(Action::Attach) => self.group_focus = self.sessions.is_empty(),
            Some(Action::Pin) => self.toggle_favourite(),
            None if matches!(k.code, KeyCode::Char('K') | KeyCode::Char('J')) => {
                self.move_favourite(if k.code == KeyCode::Char('K') { -1 } else { 1 })
            }
            Some(Action::Rename) => match self.group_sel.clone() {
                Some(g) if g != UNTAGGED => self.mode = Mode::RenameGroup(g),
                _ => self.status_line = "untagged isn't a group you can rename".into(),
            },
            _ => return false,
        }
        true
    }

    /// Header: the logo and the name beside it, then one toolbar under the
    /// name: tabs │ search │ sort │ live/archived, each with its key. In a
    /// one-row `area` (a short window), the toolbar alone.
    pub(crate) fn draw_bars(&self, f: &mut Frame, area: Rect) {
        let compact = area.height < 4;
        // The sort the list is in (a `sort:` search token's too).
        let list_sort = self.list_sort();
        let tab = |t: Tab| -> Span<'static> {
            let active = self.tab == t;
            Span::styled(
                format!(" {} ", t.label()),
                if active {
                    Style::default()
                        .fg(theme::accent())
                        .bg(theme::chip())
                        .bold()
                } else {
                    theme::muted()
                },
            )
        };
        // Small, quiet keycaps: the key that changes each setting.
        let key = |a: Action| {
            Span::styled(
                format!(" {} ", self.keys.label(a)),
                Style::default().fg(theme::muted_c()).bg(theme::chip()),
            )
        };
        // The logo: a stern robot (dark red, double outline like the name's letters) with a crown
        // (dark gold) set into its head, four rows tall.
        let (crown, robot, eye) = theme::logo();
        let red = Style::default().fg(robot);
        let eyes = Style::default().fg(eye);
        let logo = [
            vec![
                Span::styled(" ╔", red),
                Span::styled("▲▲▲", Style::default().fg(crown)),
                Span::styled("╗", red),
            ],
            vec![
                Span::styled(" ║", red),
                Span::styled("▾ ▾", eyes),
                Span::styled("║", red),
            ],
            vec![
                Span::styled(" ║ ", red),
                Span::styled("▬", eyes),
                Span::styled(" ║", red),
            ],
            vec![Span::styled(" ╚═══╝", red)],
        ];

        // The toolbar, roomy, then tighter (narrow separators, no
        // placeholder words), then the Usage measure's name goes (its Σ
        // and keycap stay), then without keycaps: the first that fits.
        // Each piece is also something to click: a tab switches to it, a
        // setting (with its keycap) presses the key that changes it.
        type Piece = (Span<'static>, Option<mouse::Hit>);
        let press = |a: Action| self.keys.event(a).map(mouse::Hit::Key);
        let build = |tier: u8| -> Vec<Piece> {
            // (No keycap for an unbound action.)
            let key = |a: Action| -> Option<Piece> {
                (tier < 3 && self.keys.event(a).is_some()).then(|| (key(a), press(a)))
            };
            let sep = || {
                (
                    Span::styled(
                        if tier == 0 { "  │  " } else { " │ " },
                        Style::default().fg(theme::border()),
                    ),
                    None,
                )
            };
            let mut bar: Vec<Piece> = vec![
                (tab(Tab::Sessions), Some(mouse::Hit::Tab(Tab::Sessions))),
                (tab(Tab::Groups), Some(mouse::Hit::Tab(Tab::Groups))),
            ];
            if let Some(k) = key(Action::SwitchTab) {
                bar.push((Span::raw(" "), None));
                bar.push(k);
            }
            bar.push(sep());
            let search = press(Action::Filter);
            bar.push((Span::styled("⌕ ", theme::muted()), search.clone()));
            if self.filter.trim().is_empty() {
                if tier == 0 {
                    bar.push((Span::styled("search ", theme::faint()), search));
                }
            } else {
                bar.push((
                    Span::styled(
                        format!("{} ", self.filter),
                        Style::default().fg(theme::yellow()).bold(),
                    ),
                    search,
                ));
                if let Some(k) = key(Action::Cancel) {
                    bar.push(k);
                    bar.push((
                        Span::styled(" clear ", theme::faint()),
                        press(Action::Cancel),
                    ));
                }
            }
            bar.extend(key(Action::Filter));
            bar.push(sep());
            let sort = press(Action::Sort);
            bar.push((Span::styled("⇅ ", theme::muted()), sort.clone()));
            bar.push((
                Span::styled(
                    // (The usage sort names its measure: the Usage
                    // column, which would say, may be hidden for width.)
                    if list_sort == SortMode::Usage {
                        format!("{} ", self.usage.title())
                    } else {
                        format!("{} ", list_sort.title())
                    },
                    // (The quieter accent of the headers it switches.)
                    Style::default().fg(theme::accent_dim()),
                ),
                sort,
            ));
            // The direction: names A→Z, times newest first, unless flipped.
            let ascending = (list_sort == SortMode::Name) != self.reverse;
            bar.push((
                Span::styled(
                    if ascending { "▲ " } else { "▼ " },
                    Style::default().fg(theme::accent()),
                ),
                press(Action::ReverseSort),
            ));
            bar.extend(key(Action::Sort));
            if let Some(k) = key(Action::ReverseSort) {
                bar.push((Span::raw(" "), None));
                bar.push(k);
            }
            // The sort's dividers, when it has any: `┄ 24h` (`┄ off`
            // without any); a plain `┄` when only the pinned line is on
            // (in any sort). A click opens their settings. (The sort the
            // list is in: a `sort:` search token's too.)
            let sort = list_sort;
            // (The pinned line as drawn: on, with a gap for it.)
            let pinned = self.pinned_gap().is_some();
            let shown = rlord_core::dividers::shown_for(sort, self.usage);
            if shown || pinned {
                let open = Some(mouse::Hit::Dividers(crate::dividers::Click::Open));
                let set = self.config.list.dividers.active(sort, self.usage);
                bar.push((Span::raw("  "), None));
                bar.push((
                    Span::styled("┄ ", Style::default().fg(theme::divider())),
                    open.clone(),
                ));
                if tier < 2 && !(set.is_empty() && pinned) {
                    let (text, style) = if set.is_empty() {
                        ("off".to_string(), theme::faint())
                    } else {
                        (
                            set.iter()
                                .map(ToString::to_string)
                                .collect::<Vec<_>>()
                                .join(" "),
                            Style::default().fg(theme::accent_dim()),
                        )
                    };
                    bar.push((Span::styled(format!("{text} "), style), open));
                }
                bar.extend(key(Action::Dividers));
            }
            bar.push(sep());
            // What the Usage column shows; a click (or its key) moves it on:
            // turns → tokens → context.
            let usage = Some(mouse::Hit::CycleUsage);
            bar.push((Span::styled("Σ ", theme::muted()), usage.clone()));
            if tier < 2 {
                bar.push((
                    Span::styled(
                        format!("{} ", self.usage.title()),
                        Style::default().fg(theme::accent_dim()),
                    ),
                    usage,
                ));
            }
            bar.extend(key(Action::Usage));
            bar.push(sep());
            let archived = press(Action::ToggleArchived);
            bar.push((Span::styled("◷ ", theme::muted()), archived.clone()));
            bar.push((
                if self.show_archived {
                    Span::styled("archived ", Style::default().fg(theme::yellow()).bold())
                } else {
                    Span::styled("live ", Style::default().fg(theme::text()))
                },
                archived,
            ));
            bar.extend(key(Action::ToggleArchived));
            // In the archived view: how to get back, when Esc would really
            // go there (list showing, nothing nearer takes Esc). Clicking it goes back too.
            if matches!(self.mode, Mode::Normal) && self.esc_target() == EscTarget::LeaveArchived {
                if let Some(k) = key(Action::Cancel) {
                    let back = press(Action::Cancel);
                    bar.push((Span::raw(" "), None));
                    bar.push(k);
                    // (Tighter tiers: the keycap alone.)
                    if tier < 2 {
                        bar.push((Span::styled(" back", theme::muted()), back));
                    }
                }
            }
            bar
        };
        // Beside the 6-column logo and its gap (compact: one cell in).
        let left = if compact { 1 } else { 8 };
        let room = area.width.saturating_sub(left) as usize;
        let width = |b: &[Piece]| b.iter().map(|(s, _)| s.width()).sum::<usize>();
        let pieces = (0..4)
            .map(build)
            .find(|b| width(b) <= room)
            .unwrap_or_else(|| build(3));
        // The name in big letters where it fits, with room beside it for
        // at least the update notice's "↑ X.Y.Z" when there is one (else
        // the spaced name, which leaves the first row to the notice).
        let notice_min = self
            .update_latest
            .as_deref()
            .filter(|l| rlord_core::releases::newer(l, env!("CARGO_PKG_VERSION")))
            .map_or(0, |l| format!("↑ {l}").chars().count() as u16 + 3);
        let big = area.width >= 52 + notice_min;
        // The toolbar is on the logo's last row (wide) or the one above.
        let bar_row = if compact {
            0
        } else if big {
            3
        } else {
            2
        };
        self.hits.spans(
            area.x + left,
            area.y + bar_row,
            pieces.iter().map(|(s, h)| (s.width() as u16, h.clone())),
        );
        let bar_w = width(&pieces) as u16;
        let bar: Vec<Span<'static>> = pieces.into_iter().map(|(s, _)| s).collect();
        if compact {
            let row = Rect {
                x: area.x + left,
                width: area.width.saturating_sub(left),
                height: 1,
                ..area
            };
            f.render_widget(Paragraph::new(Line::from(bar)), row);
            self.draw_update_notice(f, area, &[(0, left + bar_w)]);
            return;
        }

        // The name, in the robot's red.
        // Box-drawn letters three rows tall where they fit, else one
        // spaced line.
        const BIG: [(&str, &str); 3] = [
            ("╦═╗╔═╗╔╗ ╔═╗╔╦╗", "  ╔═╗╦  ╦╔═╗╦═╗╦  ╔═╗╦═╗╔╦╗"),
            ("╠╦╝║ ║╠╩╗║ ║ ║ ", "  ║ ║╚╗╔╝║╣ ╠╦╝║  ║ ║╠╦╝ ║║"),
            ("╩╚═╚═╝╚═╝╚═╝ ╩ ", "  ╚═╝ ╚╝ ╚═╝╩╚═╩═╝╚═╝╩╚══╩╝"),
        ];
        let robot_s = Style::default().fg(robot).bold();
        let gap = || Span::raw("  ");
        let beside = |mut l: Vec<Span<'static>>, rest: Vec<Span<'static>>| {
            l.push(gap());
            l.extend(rest);
            Line::from(l)
        };
        let [l0, l1, l2, l3] = logo;
        let lines = if big {
            let big = |(a, b): (&str, &str)| {
                vec![
                    Span::styled(a.to_string(), robot_s),
                    Span::styled(b.to_string(), robot_s),
                ]
            };
            vec![
                beside(l0, big(BIG[0])),
                beside(l1, big(BIG[1])),
                beside(l2, big(BIG[2])),
                beside(l3, bar),
            ]
        } else {
            vec![
                Line::from(l0),
                beside(
                    l1,
                    vec![
                        Span::styled("R O B O T", robot_s),
                        Span::raw("   "),
                        Span::styled("O V E R L O R D", robot_s),
                    ],
                ),
                beside(l2, bar),
                Line::from(l3),
            ]
        };
        // Past what the first row holds: the logo's top and (wide) the name's.
        // Else past the toolbar, else past the logo on its last row.
        let used = lines[0].width() as u16;
        let places = [
            (0, used),
            (bar_row, left + bar_w),
            (3, lines[3].width() as u16),
        ];
        f.render_widget(Paragraph::new(lines), area);
        self.draw_update_notice(f, area, &places);
    }

    /// "↑ X.Y.Z available · <how to update>", in the accent, at the right
    /// of a header row: when the daemon's check found a release newer than
    /// this TUI. `places`: (row, columns already used on it), in order of
    /// preference; the first with room for the notice, shortened down to
    /// "↑ X.Y.Z" before the next is tried. Left out only when none has
    /// room even for that.
    fn draw_update_notice(&self, f: &mut Frame, area: Rect, places: &[(u16, u16)]) {
        let Some((row, text)) = places.iter().find_map(|&(row, used)| {
            let room = area.width.saturating_sub(used + 3) as usize;
            update_notice(
                self.update_latest.as_deref(),
                env!("CARGO_PKG_VERSION"),
                self.update_command,
                room,
            )
            .map(|t| (row, t))
        }) else {
            return;
        };
        let text = Span::styled(text, Style::default().fg(theme::accent()).bold());
        let w = text.width() as u16;
        let row = Rect {
            x: area.x + area.width - 1 - w,
            y: area.y + row,
            width: w,
            height: 1,
        };
        f.render_widget(Paragraph::new(text), row);
    }

    /// The groups tab: group column + the selected group's sessions.
    pub(crate) fn draw_groups(&mut self, f: &mut Frame, area: Rect) {
        let col_w = self
            .groups
            .iter()
            // label + space + 2-digit count + borders, padding and the
            // selection bar (2 + 2 + 2).
            .map(|(t, _)| group_label(t).chars().count() + 11)
            .max()
            .unwrap_or(12)
            .clamp(18, 30) as u16;
        // A phone: the sessions' names come first, so the column is just
        // wide enough for its labels, without counts (the sessions pane's
        // title has the selected group's).
        let narrow = area.width < crate::list_cols::NARROW;
        let col_w = if narrow {
            self.groups
                .iter()
                .map(|(t, _)| group_label(t).chars().count() as u16 + 8)
                .max()
                .unwrap_or(12)
                .clamp(10, col_w)
                .min(area.width / 3)
        } else {
            col_w
        };
        let [left, right] =
            RLayout::horizontal([Constraint::Length(col_w), Constraint::Min(1)]).areas(area);
        let items: Vec<ListItem> = self
            .groups
            .iter()
            .map(|(t, n)| {
                let label = group_label(t);
                let pad = (col_w as usize)
                    .saturating_sub(label.chars().count() + 8)
                    .max(1);
                let style = if t == UNTAGGED {
                    theme::faint().italic()
                } else {
                    Style::default().fg(theme::tag_color(t))
                };
                let fav = self.group_order.iter().any(|o| o == t);
                ListItem::new(Line::from(vec![
                    Span::styled(
                        if fav { "★ " } else { "  " },
                        Style::default().fg(theme::yellow()),
                    ),
                    Span::styled(label, style),
                    Span::raw(if narrow {
                        String::new()
                    } else {
                        " ".repeat(pad)
                    }),
                    Span::styled(
                        if narrow {
                            String::new()
                        } else {
                            format!("{n:>2}")
                        },
                        theme::faint(),
                    ),
                ]))
            })
            .collect();
        let block = self.archived_tint(theme::panel(theme::title("Groups"), self.group_focus));
        if items.is_empty() {
            let msg = vec![
                Line::from(""),
                Line::from(" no groups yet").dim(),
                Line::from(""),
                Line::from(format!(" {} tags a session", self.keys.label(Action::Tags))).dim(),
                Line::from(" or ask the overlord").dim(),
                Line::from(" to organize them").dim(),
            ];
            f.render_widget(Paragraph::new(msg).block(block), left);
        } else {
            let list = List::new(items)
                .block(block)
                .highlight_style(if self.group_focus {
                    theme::selected()
                } else {
                    Style::default().bold()
                })
                .highlight_symbol(if self.group_focus {
                    theme::SELECT_BAR
                } else {
                    "› "
                })
                .highlight_spacing(ratatui::widgets::HighlightSpacing::Always);
            f.render_stateful_widget(list, left, &mut self.group_state);
            // For the mouse: the column (wheel), then each visible group.
            self.hits.add(left, mouse::Hit::Groups);
            let inner = Rect {
                x: left.x + 1,
                y: left.y + 1,
                width: left.width.saturating_sub(2),
                height: left.height.saturating_sub(2),
            };
            let top = self.group_state.offset();
            let n = self.groups.len();
            let end = n.min(top + inner.height as usize);
            for i in top..end {
                self.hits
                    .row(inner, inner.y + (i - top) as u16, mouse::Hit::Group(i));
            }
            // Groups off screen, counted on the border as the session list
            // does; a click selects a group a page that way.
            let shown = end.saturating_sub(top).max(1);
            let mut more = |k: usize, arrow: &str, y: u16, to: usize| {
                let l = Line::from(Span::styled(format!(" {arrow} {k} more "), theme::muted()));
                let w = (l.width() as u16).min(left.width.saturating_sub(4));
                let r = Rect::new(left.x + left.width.saturating_sub(w + 2), y, w, 1);
                f.render_widget(Paragraph::new(l), r);
                self.hits.add(r, mouse::Hit::MoreGroups(to));
            };
            if top > 0 && left.height >= 2 {
                more(top, "↑", left.y, top.saturating_sub(shown));
            }
            if end < n && left.height >= 2 {
                let to = (top + 2 * shown - 1).min(n - 1);
                more(n - end, "↓", left.y + left.height - 1, to);
            }
        }
        self.draw_list(f, right);
    }

    /// Title for the session table on either tab. In the archived view it
    /// leads with "Archived" in yellow (as the toolbar's switch), so it's
    /// plain which list this is.
    pub(crate) fn list_title(&self) -> Line<'static> {
        let archived = || Span::styled("Archived", Style::default().fg(theme::yellow()).bold());
        match self.tab {
            Tab::Sessions if self.show_archived => Line::from(vec![
                " ".into(),
                archived(),
                format!("  {} ", self.all.len()).into(),
            ]),
            Tab::Sessions => format!(" Sessions  {} ", self.all.len()).into(),
            Tab::Groups => {
                let text = match &self.group_sel {
                    Some(g) => format!("{}  {} ", group_label(g), self.sessions.len()),
                    None => "No sessions ".into(),
                };
                if self.show_archived {
                    Line::from(vec![" ".into(), archived(), " · ".into(), text.into()])
                } else {
                    format!(" {text}").into()
                }
            }
        }
    }

    /// Where Esc goes in the list, nearest layer first: out of a group (to
    /// the group list), back from an earlier overlord conversation, the
    /// search filter cleared, then out of the archived view. The Cancel
    /// handler and the toolbar's `esc back` hint both ask this.
    pub(crate) fn esc_target(&self) -> EscTarget {
        if self.tab == Tab::Groups && !self.group_focus {
            EscTarget::GroupList
        } else if self.conv_sel > 0 {
            EscTarget::Conversation
        } else if !self.filter.is_empty() {
            EscTarget::Filter
        } else if self.show_archived {
            EscTarget::LeaveArchived
        } else {
            EscTarget::Nothing
        }
    }

    /// The archived view's panes sit on their own faint tint
    /// (`archived_bg`), so it never passes for the live list.
    pub(crate) fn archived_tint<'a>(&self, block: Block<'a>) -> Block<'a> {
        if self.show_archived {
            block.style(theme::base().bg(theme::archived_bg()))
        } else {
            block
        }
    }
}

/// The header's update notice: `latest` is newer than `current` (this
/// TUI's version), in at most `room` columns: with `command` (how to
/// update), else without it, else just `↑ X.Y.Z`, else none.
pub(crate) fn update_notice(
    latest: Option<&str>,
    current: &str,
    command: &str,
    room: usize,
) -> Option<String> {
    let latest = latest.filter(|l| rlord_core::releases::newer(l, current))?;
    let short = format!("↑ {latest} available");
    [format!("{short} · {command}"), short, format!("↑ {latest}")]
        .into_iter()
        .find(|t| t.chars().count() <= room)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_update_notice_shows_only_a_newer_release() {
        let n = |l: Option<&str>, room| update_notice(l, "1.20.0", "brew upgrade rlord", room);
        assert_eq!(
            n(Some("1.21.0"), 80).as_deref(),
            Some("↑ 1.21.0 available · brew upgrade rlord")
        );
        assert_eq!(n(Some("1.20.0"), 80), None, "the same");
        assert_eq!(n(Some("1.19.3"), 80), None, "older");
        assert_eq!(n(Some("1.20.0-dev.4"), 80), None, "its own dev build");
        assert_eq!(n(None, 80), None, "not known");
        assert_eq!(n(Some("garbage"), 80), None);
        // Short of room: the command goes, then "available", then all of it.
        assert_eq!(n(Some("1.21.0"), 20).as_deref(), Some("↑ 1.21.0 available"));
        assert_eq!(n(Some("1.21.0"), 10).as_deref(), Some("↑ 1.21.0"));
        assert_eq!(n(Some("1.21.0"), 8).as_deref(), Some("↑ 1.21.0"));
        assert_eq!(n(Some("1.21.0"), 7), None);
        // A dev build sees its release.
        assert!(update_notice(Some("1.21.0"), "1.21.0-dev.2", "rlord update", 80).is_some());
    }

    /// A failed `update.status` is asked again at the next refresh; an
    /// answer waits `UPDATE_ASK`.
    #[test]
    fn a_failed_update_status_is_asked_again() {
        let (_tx, rx) = std::sync::mpsc::channel();
        let keys = KeyMap::from_config(&Keys::default()).unwrap();
        let mut app = App::new(rx, Config::default(), keys);
        app.took_update_status(Err(anyhow::anyhow!("no daemon")));
        assert!(app.update_asked.is_none(), "not stamped");
        app.took_update_status(Ok(json!({"latest": "99.0.0"})));
        assert!(app.update_asked.is_some());
        assert_eq!(app.update_latest.as_deref(), Some("99.0.0"));
    }

    /// Drawn in the header's first row, right of the name, in the accent;
    /// never over the logo or the name; shortened to "↑ X.Y.Z", then moved
    /// to a row with room, before it is left out.
    #[test]
    fn the_update_notice_sits_in_the_header() {
        let (_tx, rx) = std::sync::mpsc::channel();
        let keys = KeyMap::from_config(&Keys::default()).unwrap();
        let mut app = App::new(rx, Config::default(), keys);
        app.update_command = "brew upgrade rlord";
        let draw = |app: &App, w: u16, h: u16| {
            let mut term =
                ratatui::Terminal::new(ratatui::backend::TestBackend::new(w, h)).unwrap();
            term.draw(|f| app.draw_bars(f, f.area())).unwrap();
            term.backend().buffer().clone()
        };
        let header = |app: &App, w: u16, h: u16| -> Vec<String> {
            let buf = draw(app, w, h);
            (0..h)
                .map(|y| (0..w).map(|x| buf[(x, y)].symbol().to_string()).collect())
                .collect()
        };
        let notice = "↑ 99.0.0 available · brew upgrade rlord";
        app.update_latest = Some("99.0.0".into());
        let rows = header(&app, 120, 4);
        assert!(
            rows[0].contains("╦═╗╔═╗") && rows[0].contains(notice),
            "{rows:#?}"
        );
        assert!(rows[1..].iter().all(|r| !r.contains("available")));
        // In the accent, bold: not muted.
        let buf = draw(&app, 120, 4);
        let x = (0..120).find(|&x| buf[(x, 0)].symbol() == "↑").unwrap();
        assert_eq!(buf[(x, 0)].fg, theme::accent());
        assert!(buf[(x, 0)].modifier.contains(Modifier::BOLD));
        // Narrow: beside the logo's top; short: the command goes.
        let rows = header(&app, 50, 4);
        assert!(
            rows[0].contains("╔▲▲▲╗") && rows[0].contains(notice),
            "{rows:#?}"
        );
        let rows = header(&app, 75, 4);
        assert!(rows[0].contains("↑ 99.0.0 available") && !rows[0].contains("brew"));
        // Shorter: just the version.
        let rows = header(&app, 64, 4);
        assert!(
            rows[0].contains("↑ 99.0.0") && !rows[0].contains("available"),
            "{rows:#?}"
        );
        // No room beside the big name: the spaced name, the notice on
        // the first row. Never dropped.
        for w in [56, 60] {
            let rows = header(&app, w, 4);
            assert!(rows[0].contains("↑ 99.0.0"), "{w}: {rows:#?}");
            assert!(rows[1].contains("R O B O T"), "{w}: {rows:#?}");
        }
        app.update_latest = None;
        assert!(header(&app, 56, 4)[0].contains("╦═╗╔═╗"), "no notice: big");
        app.update_latest = Some("99.0.0".into());
        // Compact: after the toolbar, if it fits.
        let rows = header(&app, 200, 1);
        assert!(
            rows[0].contains("sessions") && rows[0].contains(notice),
            "{rows:#?}"
        );
        // Not newer, or not known: nothing.
        for latest in [Some(env!("CARGO_PKG_VERSION")), Some("0.1.0"), None] {
            app.update_latest = latest.map(str::to_string);
            let rows = header(&app, 120, 4);
            assert!(rows.iter().all(|r| !r.contains("available")), "{latest:?}");
        }
    }

    #[test]
    fn groups_count_tags_and_untagged() {
        let s = |tags: &[&str]| json!({"tags": tags});
        let all = vec![s(&["web", "wip"]), s(&["web"]), s(&[]), s(&["api"])];
        let g = group_list(&all, &[]);
        assert_eq!(
            g,
            vec![
                ("web".to_string(), 2),
                ("api".to_string(), 1),
                ("wip".to_string(), 1),
                (UNTAGGED.to_string(), 1),
            ]
        );
        // A session with two tags is in both groups.
        assert!(in_group(&all[0], "web") && in_group(&all[0], "wip"));
        assert!(in_group(&all[2], UNTAGGED) && !in_group(&all[1], UNTAGGED));
    }

    #[test]
    fn favourites_lead_in_their_order() {
        let s = |tags: &[&str]| json!({"tags": tags});
        let all = vec![s(&["web", "wip"]), s(&["web"]), s(&[]), s(&["api"])];
        // "gone" has no sessions: not shown, but keeps its place.
        let order = ["wip".to_string(), "gone".to_string(), "api".to_string()];
        let names: Vec<String> = group_list(&all, &order).into_iter().map(|g| g.0).collect();
        assert_eq!(names, ["wip", "api", "web", UNTAGGED]);
    }
}

#[cfg(test)]
mod back_tests {
    use super::*;
    use ratatui::crossterm::event::{KeyEvent, KeyModifiers};

    #[test]
    fn esc_h_and_left_leave_a_group() {
        let (_tx, rx) = std::sync::mpsc::channel();
        let keys = KeyMap::from_config(&Keys::default()).unwrap();
        let mut app = App::new(rx, Config::default(), keys);
        app.tab = Tab::Groups;
        for code in [KeyCode::Esc, KeyCode::Char('h'), KeyCode::Left] {
            app.group_focus = false;
            let k = KeyEvent::new(code, KeyModifiers::NONE);
            let action = app.keys.action(&k);
            assert!(app.handle_groups_key(&k, action), "{code:?}");
            assert!(app.group_focus, "{code:?} should return to the group list");
        }
        // H / L step along sessions tab ⇄ group list ⇄ inside the group.
        app.sessions = vec![json!({"name": "a"})];
        app.tab = Tab::Sessions;
        app.tab_step(1);
        assert!(
            app.tab == Tab::Groups && app.group_focus,
            "L: to the group list"
        );
        app.sessions = vec![json!({"name": "a"})];
        app.tab_step(1);
        assert!(!app.group_focus, "L again: into the group");
        app.tab_step(-1);
        assert!(
            app.tab == Tab::Groups && app.group_focus,
            "H: back to the list"
        );
        app.tab_step(-1);
        assert_eq!(app.tab, Tab::Sessions, "H again: the sessions tab");
        // `l` (and →) go into the highlighted group when it has sessions.
        app.tab = Tab::Groups;
        app.sessions = vec![json!({"name": "a"})];
        for code in [KeyCode::Char('l'), KeyCode::Right] {
            app.group_focus = true;
            let k = KeyEvent::new(code, KeyModifiers::NONE);
            let action = app.keys.action(&k);
            assert!(app.handle_groups_key(&k, action), "{code:?}");
            assert!(!app.group_focus, "{code:?} should enter the group");
        }
    }
}
