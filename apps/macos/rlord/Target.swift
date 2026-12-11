// Which rlord the window shows, and what a target's mode gives the window.
//
// A target is this Mac (local mode: LocalMode.swift) or a paired computer
// (remote mode: RemoteMode.swift, one engine each). Choosing one is the
// app's one piece of native UI beyond the page (the user's call 7 in
// docs/working/mac-app.md): the Server menu (Servers.swift).

import AppKit
import WebKit

/// A server the window can show.
enum Target: Equatable, Hashable {
    /// This Mac's rlord, through its web plugin on loopback (LocalPage.swift).
    case local
    /// A paired computer, by the app's id for it (its folder's name).
    case remote(String)

    /// How the app names it in its files and notifications.
    var key: String {
        switch self {
        case .local: "local"
        case .remote(let id): id
        }
    }

    init(key: String) {
        self = key == "local" ? .local : .remote(key)
    }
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
    /// A paired computer that unpaired or revoked this Mac from its side,
    /// or whose pairing expired (its name): pair again, or remove it.
    case unpaired(String, expired: Bool = false)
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

/// A notification's click for a page that may not be listening yet (a
/// cold launch, this Mac's page while a remote is shown, a page being
/// replaced): its route waits, the latest click's, until the page says it
/// is ready (its first `settings` after a load), then goes to it once.
struct RouteHold: Equatable {
    private(set) var route: String?

    /// The route to hand the page now, or nil: held until `ready`.
    mutating func open(_ r: String, ready: Bool) -> String? {
        if ready {
            route = nil
            return r
        }
        route = r
        return nil
    }

    /// The page is ready: the held route, if any (once).
    mutating func ready() -> String? {
        defer { route = nil }
        return route
    }
}
