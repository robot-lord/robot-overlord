//! The overlord overlay follows its terminal's size. tmux sizes a popup
//! once, when it opens: a terminal that grows leaves it small, one that
//! shrinks only squeezes it, and tmux has no command to resize an open
//! one. So tmux's `client-resized` hook (`tmux::set_presence_hooks`, run
//! only on the overlay's client) tells the daemon (`overlay.resized`),
//! and once the size has held still for `QUIET` the overlay is opened
//! again at its configured size (`ui::reopen_overlay`). Dragging a window
//! edge sends many resizes: one reopen, after the last.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::ui::Overlay;
use crate::Daemon;

/// How long a terminal's size must hold still before the overlay is
/// opened again at it.
pub const QUIET: Duration = Duration::from_millis(200);

/// A resize waiting to settle. Some while a waiter thread runs (it takes
/// it when it fires), so at most one waits.
#[derive(Default)]
pub struct Resize(Mutex<Option<Wait>>);

#[derive(Debug, Clone, PartialEq)]
struct Wait {
    /// The overlay as it was when its terminal last resized.
    overlay: Overlay,
    last: Instant,
}

/// What a resize report starts (`Resize::note`).
#[derive(Debug, PartialEq, Eq)]
pub enum Noted {
    /// No overlay on that terminal: nothing to do.
    Ignored,
    /// A waiter is already running; it waits for this one too.
    Waiting,
    /// The caller starts the waiter (`Resize::step` until it fires).
    StartWaiter,
}

/// What the waiter does next (`Resize::step`).
#[derive(Debug, PartialEq)]
pub enum Step {
    Sleep(Duration),
    /// Quiet long enough: open this overlay again (if it still is one).
    Reopen(Overlay),
}

impl Resize {
    /// `client` resized while `open` is the overlay (None: none open).
    pub fn note(&self, open: Option<&Overlay>, client: &str, now: Instant) -> Noted {
        let Some(o) = open.filter(|o| o.client == client) else {
            return Noted::Ignored;
        };
        let mut w = self.0.lock().expect("resize mutex");
        let start = w.is_none();
        *w = Some(Wait {
            overlay: o.clone(),
            last: now,
        });
        if start {
            Noted::StartWaiter
        } else {
            Noted::Waiting
        }
    }

    /// The waiter's next move at `now`: sleep out the rest of the quiet
    /// period, or (once it has passed) reopen, which ends the wait.
    pub fn step(&self, now: Instant) -> Step {
        let mut w = self.0.lock().expect("resize mutex");
        let Some(wait) = w.as_ref() else {
            // (Never: only the waiter takes it.)
            return Step::Sleep(Duration::ZERO);
        };
        let due = wait.last + QUIET;
        if now < due {
            return Step::Sleep(due - now);
        }
        Step::Reopen(w.take().expect("checked above").overlay)
    }

    /// The waiter couldn't start: the next resize starts one.
    fn abandon(&self) {
        *self.0.lock().expect("resize mutex") = None;
    }
}

/// `overlay.resized`: tmux says `client` changed size. Cheap: it runs on
/// every resize event of the overlay's terminal.
pub fn resized(d: &Daemon, client: &str) {
    let open = d.overlay.lock().expect("ui mutex").clone();
    if d.overlay_resize.note(open.as_ref(), client, Instant::now()) != Noted::StartWaiter {
        return;
    }
    let me = d.me.clone();
    let spawned = std::thread::Builder::new()
        .name("overlay-resize".into())
        .spawn(move || loop {
            let Some(d) = me.upgrade() else { return };
            match d.overlay_resize.step(Instant::now()) {
                Step::Sleep(t) => {
                    drop(d);
                    std::thread::sleep(t.max(Duration::from_millis(10)));
                }
                Step::Reopen(o) => {
                    if let Err(e) = crate::ui::reopen_overlay(&d, &o) {
                        tracing::warn!(error = %e, "opening the overlay again at its new size");
                    }
                    return;
                }
            }
        });
    if let Err(e) = spawned {
        tracing::warn!(error = %e, "starting the overlay's resize waiter");
        d.overlay_resize.abandon();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn overlay(client: &str, token: u64) -> Overlay {
        Overlay {
            client: client.into(),
            token,
            landing: false,
        }
    }

    #[test]
    fn only_the_overlays_terminal_counts() {
        let r = Resize::default();
        let now = Instant::now();
        assert_eq!(r.note(None, "/dev/ttys1", now), Noted::Ignored);
        let o = overlay("/dev/ttys1", 3);
        assert_eq!(r.note(Some(&o), "/dev/ttys2", now), Noted::Ignored);
        assert!(r.0.lock().unwrap().is_none(), "nothing waits");
        assert_eq!(r.note(Some(&o), "/dev/ttys1", now), Noted::StartWaiter);
    }

    #[test]
    fn a_drag_reopens_once_after_it_settles() {
        let r = Resize::default();
        let o = overlay("/dev/ttys1", 3);
        let t0 = Instant::now();
        let ms = |n| t0 + Duration::from_millis(n);
        // The first event starts the waiter; the rest join it.
        assert_eq!(r.note(Some(&o), "/dev/ttys1", t0), Noted::StartWaiter);
        assert_eq!(
            r.step(ms(50)),
            Step::Sleep(QUIET - Duration::from_millis(50))
        );
        for n in [60, 120, 180] {
            assert_eq!(r.note(Some(&o), "/dev/ttys1", ms(n)), Noted::Waiting);
        }
        // Each event pushes the reopen back: due QUIET after the last.
        assert_eq!(r.step(ms(250)), Step::Sleep(ms(180) + QUIET - ms(250)));
        assert_eq!(r.step(ms(180) + QUIET), Step::Reopen(o.clone()));
        // Done: the next resize starts a new wait.
        assert!(r.0.lock().unwrap().is_none());
        assert_eq!(r.note(Some(&o), "/dev/ttys1", ms(900)), Noted::StartWaiter);
    }

    #[test]
    fn the_reopen_is_for_the_overlay_as_last_resized() {
        // Replaced mid-drag (closed and opened again): the newest is the
        // one `reopen_overlay` checks is still open.
        let r = Resize::default();
        let t0 = Instant::now();
        r.note(Some(&overlay("/dev/ttys1", 3)), "/dev/ttys1", t0);
        let newer = overlay("/dev/ttys1", 4);
        r.note(Some(&newer), "/dev/ttys1", t0 + Duration::from_millis(10));
        assert_eq!(r.step(t0 + Duration::from_secs(1)), Step::Reopen(newer));
    }

    /// Through the daemon: a burst of resizes on the overlay's terminal
    /// opens it once more, as it was opened (`landing` kept), under a new
    /// token; a resize elsewhere does nothing. (The popup itself goes to
    /// the test binary's own tmux socket, where there is no such client.)
    #[test]
    fn a_settled_burst_opens_the_overlay_again_once() {
        let _serial = crate::TMUX_TESTS.lock().unwrap_or_else(|e| e.into_inner());
        let d = Daemon::new(
            rlord_core::db::Db::open_in_memory().unwrap(),
            Default::default(),
        );
        let seq = || d.overlay_seq.load(std::sync::atomic::Ordering::SeqCst);
        let first = seq();
        let was = Overlay {
            client: "/dev/ttys1".into(),
            token: 0,
            landing: true,
        };
        *d.overlay.lock().unwrap() = Some(was.clone());
        resized(&d, "/dev/ttys2");
        for _ in 0..5 {
            resized(&d, "/dev/ttys1");
            std::thread::sleep(Duration::from_millis(20));
        }
        let start = Instant::now();
        while seq() == first && start.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(20));
        }
        // (And no second reopen after.)
        std::thread::sleep(QUIET * 2);
        assert_eq!(seq(), first + 1, "one reopen");
        let now = d.overlay.lock().unwrap().clone().expect("still open");
        assert_eq!(
            now,
            Overlay {
                token: first,
                ..was
            }
        );
    }

    #[test]
    fn a_waiter_that_never_started_doesnt_block_the_next() {
        let r = Resize::default();
        let o = overlay("/dev/ttys1", 3);
        assert_eq!(
            r.note(Some(&o), "/dev/ttys1", Instant::now()),
            Noted::StartWaiter
        );
        r.abandon();
        assert_eq!(
            r.note(Some(&o), "/dev/ttys1", Instant::now()),
            Noted::StartWaiter
        );
    }
}
