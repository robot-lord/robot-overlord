// Remote mode's web view: the Mac app's remote page (`cargo xtask web build
// --mac`, the desktop page over the engine's bridge), served from the app
// bundle as the phone app serves its page (apps/shared/Page.swift): the
// scheme handler (`rlord-app://page/`), the policy on every response
// (`connect-src 'none'`), and content rules that block every other URL.
// The page has no network path: the engine's relay link is remote mode's
// only one. Navigation is the first load and same-document changes; a web
// link the user opens goes to the default browser (Links.swift).
//
// Two message handlers, both from the page's own main frame only: `rlord`
// (the engine's bridge, as on the phone) and `rlordShell` (the Dock's
// badge, notifications, the clipboard: Bridge.swift, as in local mode).

import AppKit
import WebKit

/// Block every load but the page's own scheme. A popup (`window.open`: the
/// terminal's links) is left to the UI delegate, which makes no window and
/// hands a web link to the browser (WebKit drops a blocked `window.open`
/// before asking the app; local mode does the same).
let remotePageRules = """
    [{"trigger":{"url-filter":".*"},"action":{"type":"block"}},
     {"trigger":{"url-filter":"^rlord-app://page/"},"action":{"type":"ignore-previous-rules"}},
     {"trigger":{"url-filter":".*","resource-type":["popup"]},
      "action":{"type":"ignore-previous-rules"}}]
    """

/// The engine's message handler's name (the phone's).
let engineHandlerName = "rlord"

@MainActor
final class RemotePage: NSObject, WKNavigationDelegate, WKUIDelegate {
    /// The web view's own persistent data store (the page's preferences).
    let storeID: UUID
    let native: Native
    private(set) var webView: WKWebView?
    private var loaded = false
    private var handlers: [NSObject] = []
    /// An engine message from the page (the shell serves some itself).
    var onMessage: ((String) -> Void)?
    /// A new web view to show.
    var onWebView: ((WKWebView) -> Void)?
    var onLoadFailed: ((String) -> Void)?
    /// The page listens for the shell's events (its first `settings`
    /// since it loaded): a held notification's route can go to it.
    private(set) var ready = false
    var onReady: (() -> Void)?
    /// Opens a web link the user followed (the default browser; tests
    /// replace it).
    var openLink: (URL) -> Void = { Links.openInBrowser($0) }

    init(storeID: UUID, native: Native) {
        self.storeID = storeID
        self.native = native
    }

    func start() {
        WKContentRuleListStore.default().compileContentRuleList(
            forIdentifier: "rlord-remote-page", encodedContentRuleList: remotePageRules
        ) { [weak self] list, error in
            Task { @MainActor in
                guard let self else { return }
                guard let list else {
                    // Without the rules the page isn't loaded at all.
                    self.onLoadFailed?("The app's content rules failed: \(String(describing: error))")
                    return
                }
                self.load(list)
            }
        }
    }

    func stop() {
        if let webView {
            let c = webView.configuration.userContentController
            c.removeScriptMessageHandler(forName: engineHandlerName, contentWorld: .page)
            c.removeScriptMessageHandler(forName: shellHandlerName, contentWorld: .page)
            webView.navigationDelegate = nil
            webView.uiDelegate = nil
            webView.removeFromSuperview()
        }
        webView = nil
        handlers = []
    }

    private func load(_ rules: WKContentRuleList) {
        stop()
        loaded = false
        ready = false
        let config = WKWebViewConfiguration()
        config.setURLSchemeHandler(PageSchemeHandler(assets: PageAssets.load()), forURLScheme: pageScheme)
        config.websiteDataStore = WKWebsiteDataStore(forIdentifier: storeID)
        config.preferences.javaScriptCanOpenWindowsAutomatically = false
        config.preferences.isFraudulentWebsiteWarningEnabled = false
        config.preferences.isElementFullscreenEnabled = false
        // The page keeps running behind other windows, with the window
        // closed, and while another server is shown (its notify rule, the
        // Dock's badge).
        config.preferences.inactiveSchedulingPolicy = .none
        config.defaultWebpagePreferences.allowsContentJavaScript = true
        config.mediaTypesRequiringUserActionForPlayback = .all
        config.allowsAirPlayForMediaPlayback = false
        config.userContentController.add(rules)
        let engine = EngineHandler()
        engine.page = self
        let shell = RemoteShellHandler()
        shell.page = self
        handlers = [engine, shell]
        config.userContentController.add(engine, contentWorld: .page, name: engineHandlerName)
        config.userContentController.addScriptMessageHandler(shell, contentWorld: .page, name: shellHandlerName)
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
        web.load(URLRequest(url: URL(string: "\(pageScheme)://\(pageHost)/")!))
    }

    /// One JSON text to the page: one fixed function, the text its argument.
    func send(_ json: String) {
        webView?.callAsyncJavaScript(
            "window.__rlord_recv && window.__rlord_recv(t)", arguments: ["t": json],
            in: nil, in: .page, completionHandler: nil)
    }

    /// A notification's click: the page opens its route.
    func open(route: String) {
        guard PageNotice.isRoute(route), let webView else { return }
        webView.callAsyncJavaScript(
            "window.dispatchEvent(new CustomEvent('rlordshell', { detail: { type: 'open', route } }))",
            arguments: ["route": route], in: nil, in: .page, completionHandler: nil)
    }

    /// Only the page's own main frame may talk to the shell or the engine.
    static func fromPage(_ frame: WKFrameInfo) -> Bool {
        frame.isMainFrame && frame.securityOrigin.protocol == pageScheme
            && frame.securityOrigin.host == pageHost
    }

    fileprivate func engineSaid(_ text: String, frame: WKFrameInfo) {
        guard Self.fromPage(frame) else { return }
        onMessage?(text)
    }

    fileprivate func shellSaid(_ text: String, frame: WKFrameInfo) async -> Any? {
        guard Self.fromPage(frame), let m = ShellMessage.parse(text) else { return nil }
        if m == .settings, !ready {
            ready = true
            onReady?()
        }
        // (`reauth` is local mode's: a remote page has no token.)
        return await serveShell(m, native: native)
    }

    /// The first load of the page, and same-document (hash) changes.
    func allows(_ url: URL?, current: URL?) -> Bool {
        guard let url, url.scheme == pageScheme, url.host == pageHost else { return false }
        if !loaded {
            loaded = true
            return true
        }
        guard let current else { return false }
        return sameDocument(url, current)
    }

    // MARK: WKNavigationDelegate

    nonisolated func webView(
        _ webView: WKWebView, decidePolicyFor action: WKNavigationAction,
        decisionHandler: @escaping @MainActor (WKNavigationActionPolicy) -> Void
    ) {
        MainActor.assumeIsolated {
            let main = action.targetFrame?.isMainFrame ?? false
            if main && allows(action.request.url, current: webView.url) { return decisionHandler(.allow) }
            if Links.isOpened(action), Links.isWebLink(action.request.url), let to = action.request.url {
                openLink(to)
            }
            decisionHandler(.cancel)
        }
    }

    nonisolated func webViewWebContentProcessDidTerminate(_ webView: WKWebView) {
        // The page reloads from the bundle; it asks the engine for its state.
        MainActor.assumeIsolated {
            loaded = false
            ready = false
            _ = webView.reload()
        }
    }

    // MARK: WKUIDelegate: no windows, no panels.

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

/// Weak, so the content controller doesn't keep the page alive.
@MainActor
private final class EngineHandler: NSObject, WKScriptMessageHandler {
    weak var page: RemotePage?

    nonisolated func userContentController(
        _ c: WKUserContentController, didReceive message: WKScriptMessage
    ) {
        MainActor.assumeIsolated {
            guard let text = message.body as? String else { return }
            page?.engineSaid(text, frame: message.frameInfo)
        }
    }
}

@MainActor
private final class RemoteShellHandler: NSObject, WKScriptMessageHandlerWithReply {
    weak var page: RemotePage?

    func userContentController(
        _ c: WKUserContentController, didReceive message: WKScriptMessage
    ) async -> (Any?, String?) {
        guard let text = message.body as? String, let page else { return (nil, nil) }
        return (await page.shellSaid(text, frame: message.frameInfo), nil)
    }
}
