// Local mode: the plugin's own desktop page from this Mac, in a web view
// locked to its one origin (docs/working/mac-app.md, "Local mode").
//
// This is the only file of the app that names a URL to load (`cargo xtask
// check-deps`): loopback only, `http://127.0.0.1:<port>/` and its
// websockets (and `[::1]`, which nothing uses yet), never a name, never the
// relay host. The URL comes from `rlord web url --json`, and the shell accepts
// it only in exactly that form. The engine isn't started in this mode:
// the page gets the shell's message handler (`rlordShell`) only, never
// the engine's (`rlord`). The navigation policy and the content rules
// refuse every other origin; the plugin's own CSP refuses them as well.

import AppKit
import WebKit

/// A page URL the shell loads: `http://127.0.0.1:<port>/#t=<64 hex>`.
struct LocalURL: Equatable {
    enum Loopback: Equatable { case v4, v6 }

    let host: Loopback
    let port: Int
    let token: String

    /// `http://127.0.0.1:<port>` (no slash).
    var origin: String {
        switch host {
        case .v4: return "http://127.0.0.1:\(port)"
        case .v6: return "http://[::1]:\(port)"
        }
    }

    /// The page's websockets' origin.
    var socketOrigin: String {
        switch host {
        case .v4: return "ws://127.0.0.1:\(port)"
        case .v6: return "ws://[::1]:\(port)"
        }
    }

    /// The page with its token in the fragment (never sent to the server).
    var page: URL { URL(string: "\(origin)/#t=\(token)")! }

    /// The one form accepted; nil for anything else (a name, another
    /// scheme, a path, a query, a token of another shape).
    static func parse(_ s: String) -> LocalURL? {
        let forms: [(String, Loopback)] = [("http://127.0.0.1:", .v4), ("http://[::1]:", .v6)]
        guard let (prefix, host) = forms.first(where: { s.hasPrefix($0.0) }) else { return nil }
        let rest = s.dropFirst(prefix.count)
        guard let slash = rest.firstIndex(of: "/") else { return nil }
        let digits = rest[..<slash]
        guard (1...5).contains(digits.count), digits.allSatisfy(\.isASCIIDigit),
              digits.first != "0", let port = Int(digits), (1...65535).contains(port)
        else { return nil }
        let tail = rest[slash...]
        guard tail.hasPrefix("/#t=") else { return nil }
        let token = String(tail.dropFirst(4))
        guard token.count == 64, token.allSatisfy(\.isLowerHex) else { return nil }
        return LocalURL(host: host, port: port, token: token)
    }

    /// Whether a main-frame navigation may go to `url`: this origin's
    /// page (`/`, any fragment) and nothing else.
    func allows(_ url: URL?) -> Bool {
        guard let s = url?.absoluteString, s.hasPrefix(origin + "/") else { return false }
        let rest = s.dropFirst(origin.count + 1)
        return rest.isEmpty || rest.hasPrefix("#")
    }

    /// Whether a frame's security origin is this page's.
    func isOrigin(protocol scheme: String, host h: String, port p: Int) -> Bool {
        guard scheme == "http", p == port else { return false }
        switch host {
        case .v4: return h == "127.0.0.1"
        case .v6: return h == "::1" || h == "[::1]"
        }
    }

    /// Block every load, then let this origin's `http` and `ws` through.
    /// A popup (`window.open`) is left to the UI delegate (the last rule),
    /// which makes no window and hands a web link to the browser: WebKit
    /// drops a blocked `window.open` before asking the app, so the
    /// terminal's links would do nothing.
    var contentRules: String {
        func rule(_ prefix: String) -> String {
            var p = ""
            for c in prefix {
                if ".[]".contains(c) { p.append("\\\\") }
                p.append(c)
            }
            return #"{"trigger":{"url-filter":"^\#(p)/"},"action":{"type":"ignore-previous-rules"}}"#
        }
        return """
            [{"trigger":{"url-filter":".*"},"action":{"type":"block"}},
             \(rule(origin)),
             \(rule(socketOrigin)),
             {"trigger":{"url-filter":".*","resource-type":["popup"]},
              "action":{"type":"ignore-previous-rules"}}]
            """
    }
}

extension Character {
    fileprivate var isASCIIDigit: Bool { isASCII && isNumber }
    fileprivate var isLowerHex: Bool { ("0"..."9").contains(self) || ("a"..."f").contains(self) }
}

/// What `rlord web url --json` said.
enum WebURLAnswer: Equatable {
    /// `hotkey`: `[mac] hotkey` as rlord said it ("" = off); nil when it
    /// didn't say (an older rlord, a config that doesn't load).
    case page(LocalURL, version: String, hotkey: String?)
    /// The plugin isn't installed (`rlord web install` fixes it).
    case notInstalled(String)
    case failed(String)

    static func parse(status: Int32, stdout: String, stderr: String) -> WebURLAnswer {
        let line = stdout.split(separator: "\n").last.map(String.init) ?? ""
        guard let data = line.data(using: .utf8),
              let obj = try? JSONSerialization.jsonObject(with: data) as? [String: Any]
        else {
            if stderr.contains("--json") {
                return .failed("This rlord is older than the app: update rlord (`rlord update`).")
            }
            let said = stderr.trimmingCharacters(in: .whitespacesAndNewlines)
            return .failed(said.isEmpty ? "`rlord web url` exited with status \(status)." : said)
        }
        if let error = obj["error"] as? String {
            return obj["installed"] as? Bool == false ? .notInstalled(error) : .failed(error)
        }
        guard status == 0, let s = obj["url"] as? String, let url = LocalURL.parse(s),
              (obj["port"] as? Int).map({ $0 == url.port }) ?? true
        else {
            // (Never the URL itself: it carries the token.)
            return .failed("`rlord web url` gave an address this app doesn't load: it loads 127.0.0.1 only.")
        }
        return .page(url, version: obj["version"] as? String ?? "", hotkey: obj["hotkey"] as? String)
    }
}

/// The web views' persistent data store for local mode (the page's
/// localStorage: its token, the sidebar's width, the list's view). Its own:
/// remote mode's (round D) is another.
let localStoreID = UUID(uuidString: "6C0CA1E0-0000-4000-8000-000000000001")!

/// Owns local mode's web view. A load that isn't a same-document change
/// gets a fresh web view (same data store), so a new token in the fragment
/// is always a new document that reads it.
@MainActor
final class LocalPage: NSObject, WKNavigationDelegate, WKUIDelegate {
    let url: LocalURL
    private(set) var webView: WKWebView?
    private var rules: WKContentRuleList?
    private var handler: ShellHandler?
    /// The page asked for a fresh link.
    var onReauth: (() -> Void)?
    /// The page failed to load (the plugin is gone, the port changed).
    var onLoadFailed: ((String) -> Void)?
    /// A new web view to show.
    var onWebView: ((WKWebView) -> Void)?
    /// The page listens for the shell's events (its first `settings`
    /// since it loaded): a held notification's route can go to it.
    private(set) var ready = false
    var onReady: (() -> Void)?
    /// Opens a web link the user followed (the default browser; tests
    /// replace it).
    var openLink: (URL) -> Void = { Links.openInBrowser($0) }
    /// The badge, notifications and clipboard the page drives (Bridge.swift).
    let native: Native

    init(url: LocalURL, native: Native? = nil) {
        self.url = url
        self.native = native ?? AppNative.shared.native(for: Target.local.key)
    }

    /// Compile the content rules, then load the page in a new web view.
    func start() {
        WKContentRuleListStore.default().compileContentRuleList(
            forIdentifier: "rlord-local-\(url.port)-\(url.host == .v4 ? "4" : "6")",
            encodedContentRuleList: url.contentRules
        ) { [weak self] list, error in
            Task { @MainActor in
                guard let self else { return }
                guard let list else {
                    // Without the rules the page isn't loaded at all.
                    self.onLoadFailed?("The app's content rules failed: \(String(describing: error))")
                    return
                }
                self.rules = list
                self.load()
            }
        }
    }

    func stop() {
        if let webView {
            webView.configuration.userContentController.removeScriptMessageHandler(
                forName: shellHandlerName, contentWorld: .page)
            webView.navigationDelegate = nil
            webView.uiDelegate = nil
            webView.removeFromSuperview()
        }
        webView = nil
    }

    private func load() {
        stop()
        ready = false
        let config = WKWebViewConfiguration()
        config.websiteDataStore = WKWebsiteDataStore(forIdentifier: localStoreID)
        config.preferences.javaScriptCanOpenWindowsAutomatically = false
        config.preferences.isFraudulentWebsiteWarningEnabled = false
        config.preferences.isElementFullscreenEnabled = false
        // The page keeps running behind other windows and with the window
        // closed (its notify rule, the Dock's badge).
        config.preferences.inactiveSchedulingPolicy = .none
        config.defaultWebpagePreferences.allowsContentJavaScript = true
        config.mediaTypesRequiringUserActionForPlayback = .all
        config.allowsAirPlayForMediaPlayback = false
        if let rules { config.userContentController.add(rules) }
        let h = ShellHandler()
        h.page = self
        handler = h
        config.userContentController.addScriptMessageHandler(h, contentWorld: .page, name: shellHandlerName)
        let web = WKWebView(frame: .zero, configuration: config)
        web.navigationDelegate = self
        web.uiDelegate = self
        web.allowsLinkPreview = false
        web.allowsBackForwardNavigationGestures = false
        #if DEBUG
        web.isInspectable = true
        #endif
        webView = web
        onWebView?(web)
        web.load(URLRequest(url: url.page))
    }

    /// A message from the page: only its own main frame's. The answer (to
    /// `settings` and `notify.ask`; nil for the rest).
    fileprivate func received(_ text: String, frame: WKFrameInfo) async -> Any? {
        let o = frame.securityOrigin
        guard frame.isMainFrame, url.isOrigin(protocol: o.protocol, host: o.host, port: o.port)
        else { return nil }
        guard let m = ShellMessage.parse(text) else { return nil }
        if m == .reauth { onReauth?() }
        if m == .settings, !ready {
            ready = true
            onReady?()
        }
        return await serveShell(m, native: native)
    }

    /// A notification's click: the page opens its route.
    func open(route: String) {
        guard PageNotice.isRoute(route), let webView else { return }
        webView.callAsyncJavaScript(
            "window.dispatchEvent(new CustomEvent('rlordshell', { detail: { type: 'open', route } }))",
            arguments: ["route": route], in: nil, in: .page, completionHandler: nil)
    }

    // MARK: WKNavigationDelegate

    nonisolated func webView(
        _ webView: WKWebView, decidePolicyFor action: WKNavigationAction,
        decisionHandler: @escaping @MainActor (WKNavigationActionPolicy) -> Void
    ) {
        MainActor.assumeIsolated {
            let main = action.targetFrame?.isMainFrame ?? false
            if main && url.allows(action.request.url) { return decisionHandler(.allow) }
            // Never in this web view: a web link the user opened goes to the
            // default browser, anything else is dropped.
            if Links.isOpened(action), Links.isWebLink(action.request.url), let to = action.request.url {
                openLink(to)
            }
            decisionHandler(.cancel)
        }
    }

    nonisolated func webView(
        _ webView: WKWebView, didFailProvisionalNavigation navigation: WKNavigation!,
        withError error: Error
    ) {
        MainActor.assumeIsolated {
            // A cancelled load (ours, by the policy) isn't a failure.
            if (error as NSError).code == NSURLErrorCancelled { return }
            if (error as NSError).domain == "WebKitErrorDomain", (error as NSError).code == 102 { return }
            guard webView === self.webView else { return }
            onLoadFailed?(error.localizedDescription)
        }
    }

    nonisolated func webViewWebContentProcessDidTerminate(_ webView: WKWebView) {
        MainActor.assumeIsolated {
            ready = false
            _ = webView.reload()
        }
    }

    // MARK: WKUIDelegate: no windows, no panels.

    /// `window.open` (the terminal's links): a web link goes to the default
    /// browser; no window is ever made. (WebKit asks only on the user's
    /// gesture: `javaScriptCanOpenWindowsAutomatically` is off.)
    nonisolated func webView(
        _ webView: WKWebView, createWebViewWith configuration: WKWebViewConfiguration,
        for action: WKNavigationAction, windowFeatures: WKWindowFeatures
    ) -> WKWebView? {
        MainActor.assumeIsolated {
            if Links.isWebLink(action.request.url), let to = action.request.url { openLink(to) }
        }
        return nil
    }
}

/// The handler's name: the phone engine's is `rlord`, never registered here.
let shellHandlerName = "rlordShell"

/// Weak, so the content controller doesn't keep the page alive. It
/// answers: the page's `postMessage` returns a promise of the reply.
@MainActor
private final class ShellHandler: NSObject, WKScriptMessageHandlerWithReply {
    weak var page: LocalPage?

    func userContentController(
        _ c: WKUserContentController, didReceive message: WKScriptMessage
    ) async -> (Any?, String?) {
        guard let text = message.body as? String, let page else { return (nil, nil) }
        return (await page.received(text, frame: message.frameInfo), nil)
    }
}
