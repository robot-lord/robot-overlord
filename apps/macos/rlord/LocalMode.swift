// Local mode's shell side: find `rlord`, ask it for the page's URL, show
// the page, and go back to the same look-up when the page asks (`reauth`:
// the token was rotated, or the plugin has been gone a while) or fails to
// load. Each problem gets a screen with the one step that fixes it
// (docs/working/mac-app.md, "Local mode").

import AppKit
import WebKit

@MainActor
final class LocalMode: TargetMode {
    let target = Target.local
    private(set) var screen: Screen = .looking
    var webView: WKWebView? { screen == .page ? page?.webView : nil }
    var onChange: (() -> Void)?
    /// `[mac] hotkey` as rlord said it, on every look-up that found the
    /// page (nil: rlord said nothing).
    var onHotkey: ((String?) -> Void)?

    private var page: LocalPage?
    /// A notification's route until the page listens.
    private var held = RouteHold()
    private var rlord: String?
    private var lookingUp = false
    /// When the page was last loaded anew because it asked: a page that
    /// keeps asking gets a screen, not a reload loop.
    private var reloads: [Date] = []
    nonisolated static let maxReloads = 3
    nonisolated static let reloadWindow: TimeInterval = 60
    /// The environment rlord runs with: this app's with the login shell's
    /// over it (nil, `LoginEnv`), or the tests' demo.
    private let env: [String: String]?
    /// The badge, notifications and clipboard the page drives.
    private let native: Native

    init(env: [String: String]? = nil, native: Native? = nil) {
        self.env = env
        self.native = native ?? AppNative.shared.native(for: Target.local.key)
    }

    func start() { lookUp() }

    func stop() {
        dropPage()
        // No page, no count (a stale one would be wrong).
        native.badge(0)
    }

    private func dropPage() {
        page?.stop()
        page = nil
    }

    /// The environment rlord runs with (`LoginEnv`, once per launch).
    private var loginEnv: [String: String]?

    private func runEnv() async -> [String: String] {
        if let env { return env }
        if let loginEnv { return loginEnv }
        let e = await LoginEnv.forRlord(ProcessInfo.processInfo.environment)
        loginEnv = e
        return e
    }

    /// A notification's click: the page opens its route, once it listens.
    func open(route: String) {
        if let r = held.open(route, ready: page?.ready == true) { page?.open(route: r) }
    }

    func retry() {
        reloads = []
        lookUp()
    }

    private func show(_ s: Screen) {
        screen = s
        onChange?()
    }

    /// Whether another reload is allowed now (and counts it).
    nonisolated static func mayReload(_ reloads: inout [Date], now: Date) -> Bool {
        reloads = reloads.filter { now.timeIntervalSince($0) < reloadWindow }
        guard reloads.count < maxReloads else { return false }
        reloads.append(now)
        return true
    }

    /// Find rlord, run `rlord web url --json`, show what it says. With a
    /// page on screen (a reauth), it stays until the new one is ready.
    private func lookUp(asked: Bool = false) {
        guard !lookingUp else { return }
        if asked, !Self.mayReload(&reloads, now: Date()) {
            Task { await fail("The page keeps losing its connection to rlord.") }
            return
        }
        lookingUp = true
        if screen != .page { show(.looking) }
        Task {
            defer { lookingUp = false }
            let env = await runEnv()
            switch await RlordLocator.locate(env: env) {
            case .none(let tried):
                stop()
                show(.noRlord(tried: tried))
            case .path(let p):
                rlord = p
                switch await Rlord.webURL(p, env: env) {
                case .page(let url, _, let hotkey):
                    onHotkey?(hotkey)
                    load(url)
                case .notInstalled(let why):
                    stop()
                    show(.noPlugin(why))
                case .failed(let why): await fail(why)
                }
            }
        }
    }

    private func load(_ url: LocalURL) {
        dropPage()
        let p = LocalPage(url: url, native: native)
        p.onWebView = { [weak self] _ in self?.show(.page) }
        p.onReauth = { [weak self] in self?.lookUp(asked: true) }
        p.onLoadFailed = { [weak self] _ in self?.lookUp(asked: true) }
        p.onReady = { [weak self, weak p] in
            if let r = self?.held.ready() { p?.open(route: r) }
        }
        page = p
        p.start()
    }

    /// The failure screen, with `rlord web status` under the message.
    private func fail(_ why: String) async {
        stop()
        var detail = ""
        if let rlord {
            let r = await Rlord.run(rlord, ["web", "status"], timeout: 30, env: await runEnv())
            detail = (r.stdout + r.stderr).trimmingCharacters(in: .whitespacesAndNewlines)
        }
        show(.failed(why, detail: detail))
    }

    /// "Choose…": the user's own rlord.
    func choose(_ path: String) {
        UserDefaults.standard.set(path, forKey: RlordLocator.pathKey)
        retry()
    }

    /// "Install the web plugin": `rlord web install --yes` on the user's
    /// click (the CLI downloads and verifies; the app doesn't), its output
    /// shown, then the look-up again.
    func installPlugin() {
        guard let rlord else { return retry() }
        show(.installing(""))
        Task {
            let r = await Rlord.run(rlord, ["web", "install", "--yes"], timeout: 600, env: await runEnv())
            let out = (r.stdout + r.stderr).trimmingCharacters(in: .whitespacesAndNewlines)
            if r.status != 0 {
                show(.failed("Installing the web plugin failed.", detail: out))
                return
            }
            retry()
        }
    }
}
