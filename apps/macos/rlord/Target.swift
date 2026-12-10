// Which rlord the window shows, and what a target's mode gives the window.
//
// Round A has this Mac only. The server picker (the app's one piece of
// native UI beyond the page: this Mac and/or paired remotes, the user's
// call 7 in docs/working/mac-app.md) adds `remote` targets in round D:
// each is a `TargetMode` of its own (the engine, the bundled page), and
// the window shows whichever is chosen, as it shows `LocalMode` today.

import AppKit
import WebKit

/// A server the window can show.
enum Target: Equatable {
    /// This Mac's rlord, through its web plugin on loopback (LocalPage.swift).
    case local
}

/// What the window shows for a target: the page, or one of the shell's
/// own screens, each with the one step that fixes it.
enum Screen: Equatable {
    /// Finding rlord, starting the plugin.
    case looking
    case page
    /// No `rlord` found; what was tried.
    case noRlord(tried: [String])
    /// `rlord web url` says the plugin isn't installed.
    case noPlugin(String)
    /// `rlord web install --yes` running, its output so far.
    case installing(String)
    /// Anything else: the CLI's own message, and `rlord web status`.
    case failed(String, detail: String)
}

/// A target's side of the window.
@MainActor
protocol TargetMode: AnyObject {
    var target: Target { get }
    /// The page's web view, while `screen` is `.page`.
    var webView: WKWebView? { get }
    var screen: Screen { get }
    /// Called on every change of `screen` (or of the web view).
    var onChange: (() -> Void)? { get set }
    func start()
    func stop()
    /// The screens' buttons.
    func retry()
    /// A notification's click: the page opens `route` (its own, `#/s/<id>`).
    func open(route: String)
}
