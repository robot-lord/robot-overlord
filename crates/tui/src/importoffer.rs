//! The first-run offer to import existing work (`setup.import_offer`):
//! during initial setup (no sessions besides the overlords), once the
//! code-folder step is behind the user, rlord explains import and asks
//! once. `y` opens the overlord and sends it a fixed request that starts
//! its import flow (the user approves the list there); `d` is remembered.

use super::*;
use timed::Shown;

/// The dialog's width, borders included.
const WIDTH: u16 = 74;

/// Where you can do it later, said on `d`/Esc and in the dialog.
pub(crate) const LATER: &str = "ask the overlord \"import my sessions\" any time";

impl App {
    /// Open the offer if the daemon says it applies, once a run, when
    /// nothing else is open (else on the next pass: `poll_import_offer`).
    pub(crate) fn start_import_offer(&mut self) {
        if self.import_offer_checked {
            return;
        }
        self.import_offer_checked = true;
        // (Tests never reach a real daemon.)
        if cfg!(test) {
            return;
        }
        // Off this thread: it may read a few transcripts. Errors are
        // silent (no offer); `poll_import_offer` takes the answer.
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _ =
                tx.send(client_call(&paths::socket_path(), "setup.import_offer", Value::Null).ok());
        });
        self.import_offer_rx = Some(rx);
    }

    /// Open a pending offer once nothing else is open, and say how a
    /// `y` went (`setup.import_answer` runs in the background: a stopped
    /// overlord can take a while). True when the screen changed.
    pub(crate) fn poll_import_offer(&mut self) -> bool {
        let mut changed = false;
        if let Some(rx) = &self.import_offer_rx {
            match rx.try_recv() {
                Err(mpsc::TryRecvError::Empty) => {}
                r => {
                    self.import_offer_rx = None;
                    match r.ok().flatten() {
                        Some(v) => {
                            self.import_offer_ready = v["offer"] == true;
                            self.import_offer_from = v["from"].as_str().map(str::to_string);
                        }
                        // Not reached: not checked, so the next trigger asks.
                        None => self.import_offer_checked = false,
                    }
                }
            }
        }
        // The offer left the screen some way other than its own keys (a
        // pushed form, say), or turned out not to apply: the overlay it
        // held back opens now.
        if self.import_then_overlord
            && self.import_offer_rx.is_none()
            && !self.import_offer_ready
            && !matches!(self.mode, Mode::ImportOffer(_) | Mode::ConfirmQuit)
        {
            self.overlay_after_offer();
        }
        if let Some(rx) = &self.import_send {
            let r = try_reply(rx, "the request was lost");
            if let Some(r) = r {
                self.import_send = None;
                changed = true;
                match r {
                    Ok(_) => {
                        self.status_line =
                            "sent to the overlord: it proposes a list for you to approve".into();
                    }
                    Err(e) => {
                        self.status_line = format!("couldn't reach the overlord: {e}");
                        self.import_offer_error = Some(format!("not sent: {e}"));
                        self.import_offer_ready = true;
                    }
                }
            }
        }
        if !self.import_offer_ready || !matches!(self.mode, Mode::Normal) {
            return changed;
        }
        self.import_offer_ready = false;
        self.mode = Mode::ImportOffer(Shown::default());
        true
    }

    pub(crate) fn handle_import_offer(&mut self, k: KeyEvent, shown: Shown) {
        // It can open while the user is typing in the list: keys pressed
        // before they could have seen it are dropped.
        if !shown.ready() {
            self.mode = Mode::ImportOffer(shown);
            return;
        }
        // Quitting is never trapped; staying brings the offer back.
        if self.keys.action(&k) == Some(Action::Quit) {
            self.import_offer_ready = true;
            self.mode = Mode::ConfirmQuit;
            return;
        }
        match k.code {
            KeyCode::Char('y') => {
                // Sent in the background; `poll_import_offer` says how it
                // went. The daemon records the answer only once it's sent.
                self.import_offer_error = None;
                // The manager the offer named, so the request matches it.
                let rx = self.spawn_call(
                    "setup.import_answer",
                    json!({"answer": "yes", "from": self.import_offer_from}),
                );
                self.import_send = Some(rx);
                self.status_line = "sending to the overlord…".into();
                self.import_then_overlord = false;
                self.land_in_overlord();
            }
            KeyCode::Char('d') => {
                match client_call(
                    &paths::socket_path(),
                    "setup.import_answer",
                    json!({"answer": "no"}),
                ) {
                    Ok(_) => {
                        self.import_offer_error = None;
                        self.status_line = format!("won't ask again · {LATER}");
                        self.overlay_after_offer();
                    }
                    // Not recorded: the offer comes back with why.
                    Err(e) => {
                        self.import_offer_error = Some(format!("not saved: {e:#}"));
                        self.import_offer_ready = true;
                    }
                }
            }
            // Later: nothing recorded, so it asks again next start.
            KeyCode::Esc => {
                self.status_line = format!("asks again next start · or {LATER}");
                self.overlay_after_offer();
            }
            _ => self.mode = Mode::ImportOffer(shown),
        }
    }

    /// The offer closed without `y`: the overlay it held back (first
    /// run) opens now.
    fn overlay_after_offer(&mut self) {
        if std::mem::take(&mut self.import_then_overlord) {
            self.show_overlord();
        }
    }

    /// Show the overlay unless the import offer is about to open: then
    /// it opens once the offer closes (`overlay_after_offer`), not under it.
    pub(crate) fn show_overlord_after_offer(&mut self) {
        if self.import_offer_ready || self.import_offer_rx.is_some() {
            self.import_then_overlord = true;
        } else {
            self.show_overlord();
        }
    }

    pub(crate) fn draw_import_offer(&self, f: &mut Frame, shown: &Shown) {
        let mut lines = vec![
            Line::from(""),
            Line::from(Span::styled(
                "  Bring in the work you already have?",
                Style::default().bold(),
            )),
        ];
        lines.extend(
            offer_text(self.import_offer_from.as_deref())
                .into_iter()
                .map(|t| Line::from(Span::styled(format!("  {t}"), theme::muted()))),
        );
        lines.push(Line::from(Span::styled(
            format!("  Later: {LATER}."),
            theme::faint(),
        )));
        lines.extend([
            Line::from(""),
            keys_line(&[
                ("y", "import my sessions", Cap::Context),
                ("d", "don't ask again", Cap::Context),
            ]),
            keys_line(&[("esc", "later (asks next start)", Cap::Global)]),
        ]);
        if let Some(e) = &self.import_offer_error {
            lines.push(Line::from(Span::styled(
                format!("  {e}"),
                Style::default().fg(theme::red()),
            )));
        }
        self.draw_timed(f, shown, WIDTH, "Import your sessions", lines);
    }
}

/// The offer's explanation, a line each; `from`: an installed session
/// manager (Agent Deck) the overlord plans the move from.
fn offer_text(from: Option<&str>) -> Vec<String> {
    let mut t: Vec<String> = [
        "rlord can import conversations you started outside it (a terminal,",
        "the desktop app, another session manager). Each becomes a session",
        "here that resumes it. The overlord finds them and proposes which to",
        "import, archive or skip; nothing is imported until you approve.",
        "Claude Code and Codex conversations can be imported (not OpenCode).",
    ]
    .map(String::from)
    .to_vec();
    if let Some(from) = from {
        t.push(format!(
            "{from} found: the overlord looks at your setup there and plans"
        ));
        t.push("the move with you (rlord never changes anything in it).".into());
    }
    t
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_offer_names_an_installed_session_manager() {
        assert!(!offer_text(None).join(" ").contains("found"));
        let t = offer_text(Some("Agent Deck")).join(" ");
        assert!(
            t.contains("Agent Deck found: the overlord looks at your setup"),
            "{t}"
        );
    }

    /// `y` sends the overlord the import request and lands the user in
    /// it at once (its overlay forced open, nothing waited on).
    #[test]
    fn yes_lands_in_the_overlord() {
        let (_tx, rx) = mpsc::channel();
        let keys = KeyMap::from_config(&rlord_core::config::Keys::default()).unwrap();
        let mut app = App::new(rx, Config::default(), keys);
        app.handle_import_offer(
            KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE),
            Shown::seen_long_ago(),
        );
        assert_eq!(
            app.rpc.spawned_methods(),
            ["setup.import_answer", "ui.overlord"]
        );
        assert!(app.rpc.landed(), "{:?}", app.rpc.calls);
        assert!(app.import_send.is_some());
    }
}
