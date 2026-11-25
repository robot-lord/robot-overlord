// The WebView that draws the phone page, locked down: the page comes from
// the app bundle through a scheme handler (`rlord-app://page/`), every
// response carries the CSP, a content rule list blocks every URL off that
// scheme, every navigation but the first load and same-document changes
// is cancelled, and nothing else is on (no windows, link previews, data
// detectors or media). The page has no network path: the engine's relay
// link is the app's only one.

import ObjectiveC
import SwiftUI
import WebKit

/// The page's origin. The bridge accepts messages from it only.
let pageScheme = "rlord-app"
let pageHost = "page"

/// The policy on every file (and as a `<meta>` in app.html).
let pagePolicy =
    "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self' data:; "
    + "font-src 'self'; connect-src 'none'; base-uri 'none'; form-action 'none'; "
    + "frame-ancestors 'none'; require-trusted-types-for 'script'; trusted-types 'none'"

/// The page's files, from the manifest `cargo xtask web build --app`
/// writes beside them. Anything not listed is 404.
struct PageAssets {
    let root: URL
    let types: [String: String]
    let entry: String

    static func load(bundle: Bundle = .main) -> PageAssets? {
        guard let root = bundle.resourceURL?.appendingPathComponent("page"),
              let data = try? Data(contentsOf: root.appendingPathComponent("manifest.json"))
        else { return nil }
        return parse(root: root, manifest: data)
    }

    /// The manifest `cargo xtask web build --app` writes:
    /// `{"index": "/index.html", "csp": "…", "files": [{"path": "/assets/a.js",
    /// "type": "text/javascript; charset=utf-8", "bytes": 76407}, …]}`.
    static func parse(root: URL, manifest: Data) -> PageAssets? {
        guard let obj = try? JSONSerialization.jsonObject(with: manifest) as? [String: Any],
              let files = obj["files"] as? [[String: Any]]
        else { return nil }
        var types: [String: String] = [:]
        for f in files {
            guard let path = (f["path"] as? String).flatMap(relative), let type = f["type"] as? String
            else { return nil }
            types[path] = type
        }
        guard let entry = (obj["index"] as? String ?? "/index.html").flatMap(relative),
              types[entry] != nil
        else { return nil }
        return PageAssets(root: root, types: types, entry: entry)
    }

    /// `/assets/a.js` as `assets/a.js`; nil for anything that could leave
    /// the page's folder.
    static func relative(_ path: String) -> String? {
        guard path.hasPrefix("/"), !path.hasPrefix("//") else { return nil }
        let rel = String(path.dropFirst())
        guard !rel.isEmpty, !rel.split(separator: "/").contains(where: { $0 == ".." || $0 == "." })
        else { return nil }
        return rel
    }

    /// The file and its type for a request path, or nil (404).
    func lookup(_ urlPath: String) -> (URL, String)? {
        var path = urlPath
        while path.hasPrefix("/") { path.removeFirst() }
        if path.isEmpty { path = entry }
        guard let type = types[path] else { return nil }
        return (root.appendingPathComponent(path), type)
    }
}

/// Serves the bundled page with its headers.
final class PageSchemeHandler: NSObject, WKURLSchemeHandler {
    let assets: PageAssets?

    init(assets: PageAssets?) { self.assets = assets }

    static func headers(type: String) -> [String: String] {
        [
            "Content-Type": type,
            "Content-Security-Policy": pagePolicy,
            "X-Content-Type-Options": "nosniff",
            "Referrer-Policy": "no-referrer",
            "Cache-Control": "no-store",
        ]
    }

    func webView(_ webView: WKWebView, start task: WKURLSchemeTask) {
        guard let url = task.request.url else { return }
        guard url.scheme == pageScheme, url.host == pageHost,
              let (file, type) = assets?.lookup(url.path),
              let data = try? Data(contentsOf: file)
        else {
            task.didReceive(HTTPURLResponse(
                url: url, statusCode: 404, httpVersion: "HTTP/1.1",
                headerFields: Self.headers(type: "text/plain"))!)
            task.didFinish()
            return
        }
        task.didReceive(HTTPURLResponse(
            url: url, statusCode: 200, httpVersion: "HTTP/1.1",
            headerFields: Self.headers(type: type))!)
        task.didReceive(data)
        task.didFinish()
    }

    func webView(_ webView: WKWebView, stop task: WKURLSchemeTask) {}
}

/// Blocks every load that isn't the page's own scheme.
let contentRules = """
[{"trigger":{"url-filter":".*"},"action":{"type":"block"}},
 {"trigger":{"url-filter":"^rlord-app://page/"},"action":{"type":"ignore-previous-rules"}}]
"""

/// Owns the WebView; passes JSON between the page and the shell.
@MainActor
final class WebController: NSObject, WKNavigationDelegate, WKScriptMessageHandler, WKUIDelegate,
    UIGestureRecognizerDelegate
{
    let webView: WKWebView
    private var loaded = false
    /// Messages from the page, for the shell.
    var onMessage: ((String) -> Void)?

    override init() {
        let config = WKWebViewConfiguration()
        config.setURLSchemeHandler(PageSchemeHandler(assets: PageAssets.load()), forURLScheme: pageScheme)
        config.websiteDataStore = .nonPersistent()
        config.preferences.javaScriptCanOpenWindowsAutomatically = false
        config.preferences.isFraudulentWebsiteWarningEnabled = false
        config.preferences.isElementFullscreenEnabled = false
        config.defaultWebpagePreferences.allowsContentJavaScript = true
        config.allowsInlineMediaPlayback = false
        config.allowsAirPlayForMediaPlayback = false
        config.allowsPictureInPictureMediaPlayback = false
        config.mediaTypesRequiringUserActionForPlayback = .all
        config.dataDetectorTypes = []
        config.suppressesIncrementalRendering = false
        webView = WKWebView(frame: .zero, configuration: config)
        super.init()
        config.userContentController.add(self, contentWorld: .page, name: "rlord")
        webView.navigationDelegate = self
        webView.uiDelegate = self
        webView.allowsLinkPreview = false
        webView.allowsBackForwardNavigationGestures = true
        webView.scrollView.contentInsetAdjustmentBehavior = .never
        // The page is laid out fixed and scrolls only inside (its lists,
        // the chat): the web view's own scroll view would rubber-band the
        // whole app past a list's end.
        webView.scrollView.isScrollEnabled = false
        webView.scrollView.bounces = false
        webView.isOpaque = false
        // The page's own background (phone.css --bg), so nothing flashes
        // at launch or at the edges of the swipe back.
        webView.backgroundColor = UIColor(named: "PageBackground") ?? .systemBackground
        #if DEBUG
        webView.isInspectable = true
        // Screenshots: `-rlordAppearance dark|light` sets the page's look
        // (a simulator's own appearance setting may not reach the app).
        switch UserDefaults.standard.string(forKey: "rlordAppearance") {
        case "dark": webView.overrideUserInterfaceStyle = .dark
        case "light": webView.overrideUserInterfaceStyle = .light
        default: break
        }
        #endif
        TerminalInput.apply(to: webView)
        addEdgeSwipe()
    }

    // MARK: The back swipe from the left edge

    /// How the edge swipe was set up (the tests read it).
    static var edgeSwipeNote = ""

    /// What the page hears when the user swipes right from the left edge.
    nonisolated static let backEvent = #"{"event":"back"}"#

    /// Whether an edge swipe that ended with this translation and velocity
    /// (points, points per second, rightwards positive) goes back.
    nonisolated static func edgeSwipeGoesBack(translation: CGFloat, velocity: CGFloat) -> Bool {
        translation > 80 || (translation > 24 && velocity > 300)
    }

    /// Where a touch must begin to be the back swipe's (points from the
    /// left edge; the page's terminal ignores the same strip).
    nonisolated static let edgeWidth: CGFloat = 20

    /// The left edge's own swipe, beside WebKit's back-forward swipe: on
    /// the terminal, the page's touch handling kept WebKit's from starting,
    /// and the touch reached tmux as a drag. A pan whose touch begins in
    /// the edge strip (not iOS's edge gesture: that one needs a touch iOS
    /// saw arrive from the bezel, which neither WebKit's touch handling
    /// on a terminal nor a UI test's drag gives reliably). It waits for
    /// WebKit's to fail (so the two never both go back), takes the touch
    /// from the page when it starts, and tells the page to go back when
    /// the finger lifts far or fast enough. Not interactive: the screen
    /// changes on lift.
    private func addEdgeSwipe() {
        let edge = UIPanGestureRecognizer(target: self, action: #selector(edgeSwiped(_:)))
        edge.maximumNumberOfTouches = 1
        edge.cancelsTouchesInView = true
        edge.delegate = self
        edgeSwipe = edge
        var webKits = 0
        for g in webView.gestureRecognizers ?? [] {
            if let other = g as? UIScreenEdgePanGestureRecognizer, other.edges.contains(.left) {
                edge.require(toFail: other)
                webKits += 1
            }
        }
        // WebKit's not found (a WebKit that names it otherwise): this one
        // alone, so a swipe never goes back twice.
        if webKits == 0 { webView.allowsBackForwardNavigationGestures = false }
        Self.edgeSwipeNote = webKits == 0 ? "alone" : "after WebKit's"
        webView.addGestureRecognizer(edge)
    }

    private var edgeSwipe: UIPanGestureRecognizer?

    @objc private func edgeSwiped(_ g: UIPanGestureRecognizer) {
        guard g.state == .ended else { return }
        let view = g.view ?? webView
        if Self.edgeSwipeGoesBack(
            translation: g.translation(in: view).x, velocity: g.velocity(in: view).x)
        {
            send(Self.backEvent)
        }
    }

    /// Only a touch that begins in the edge strip is the back swipe's.
    nonisolated func gestureRecognizer(_ g: UIGestureRecognizer, shouldReceive touch: UITouch) -> Bool {
        MainActor.assumeIsolated {
            guard g === edgeSwipe else { return true }
            return touch.location(in: g.view).x < Self.edgeWidth
        }
    }

    /// And only a swipe to the right (a vertical drag from the edge is the
    /// terminal's, which the page then ignores anyway).
    nonisolated func gestureRecognizerShouldBegin(_ g: UIGestureRecognizer) -> Bool {
        MainActor.assumeIsolated {
            guard g === edgeSwipe, let pan = g as? UIPanGestureRecognizer else { return true }
            let v = pan.velocity(in: pan.view)
            return v.x > 0 && abs(v.x) > abs(v.y)
        }
    }

    /// (Beside the page's touches and WebKit's own recognizers.)
    nonisolated func gestureRecognizer(
        _ g: UIGestureRecognizer, shouldRecognizeSimultaneouslyWith other: UIGestureRecognizer
    ) -> Bool {
        true
    }

    /// Compile the content rules, then load the page.
    func start() {
        WKContentRuleListStore.default().compileContentRuleList(
            forIdentifier: "rlord-page", encodedContentRuleList: contentRules
        ) { [weak self] list, error in
            Task { @MainActor in
                guard let self else { return }
                guard let list else {
                    // Without the rules the page isn't loaded at all.
                    NSLog("rlord: content rules failed: \(String(describing: error))")
                    return
                }
                self.webView.configuration.userContentController.add(list)
                self.webView.load(URLRequest(url: URL(string: "\(pageScheme)://\(pageHost)/")!))
            }
        }
    }

    /// Send one JSON text to the page: one fixed function, the text as its
    /// argument (never a built script string).
    func send(_ json: String) {
        webView.callAsyncJavaScript(
            "window.__rlord_recv && window.__rlord_recv(t)", arguments: ["t": json],
            in: nil, in: .page, completionHandler: nil)
    }

    // MARK: WKScriptMessageHandler

    nonisolated func userContentController(
        _ controller: WKUserContentController, didReceive message: WKScriptMessage
    ) {
        MainActor.assumeIsolated {
            guard Self.fromPage(message.frameInfo), let text = message.body as? String else { return }
            onMessage?(text)
        }
    }

    /// Only the main frame of the page's own origin may talk to the shell.
    static func fromPage(_ frame: WKFrameInfo) -> Bool {
        frame.isMainFrame && frame.securityOrigin.protocol == pageScheme
            && frame.securityOrigin.host == pageHost
    }

    // MARK: WKNavigationDelegate

    nonisolated func webView(
        _ webView: WKWebView, decidePolicyFor action: WKNavigationAction,
        decisionHandler: @escaping @MainActor (WKNavigationActionPolicy) -> Void
    ) {
        MainActor.assumeIsolated {
            decisionHandler(allow(action.request.url, current: webView.url) ? .allow : .cancel)
        }
    }

    /// The first load of the page, and same-document (hash) changes.
    func allow(_ url: URL?, current: URL?) -> Bool {
        guard let url, url.scheme == pageScheme, url.host == pageHost else { return false }
        if !loaded {
            loaded = true
            return true
        }
        guard let current else { return false }
        return Self.sameDocument(url, current)
    }

    static func sameDocument(_ a: URL, _ b: URL) -> Bool {
        var x = URLComponents(url: a, resolvingAgainstBaseURL: false)
        var y = URLComponents(url: b, resolvingAgainstBaseURL: false)
        x?.fragment = nil
        y?.fragment = nil
        return x != nil && x == y
    }

    nonisolated func webViewWebContentProcessDidTerminate(_ webView: WKWebView) {
        // The page reloads from the bundle; it asks the engine for its state.
        MainActor.assumeIsolated {
            _ = webView.reload()
        }
    }

    // MARK: WKUIDelegate: no windows, no panels.

    nonisolated func webView(
        _ webView: WKWebView, createWebViewWith configuration: WKWebViewConfiguration,
        for action: WKNavigationAction, windowFeatures: WKWindowFeatures
    ) -> WKWebView? { nil }
}

/// The terminal types into xterm.js's hidden text area: the web view's
/// accessory bar (previous, next, Done) is removed, and smart quotes,
/// dashes and insert-delete are off, so what the keyboard sends is what
/// the pane gets. Done by giving the web view's content view (WebKit's
/// private `WKContentView`, the first responder for text input) a subclass
/// of rlord's with those few getters; nothing else changes.
enum TerminalInput {
    static let suffix = "_rlordTerminal"

    static func contentView(of webView: WKWebView) -> UIView? {
        webView.scrollView.subviews.first { NSStringFromClass(type(of: $0)).hasPrefix("WKContent") }
    }

    static func apply(to webView: WKWebView) {
        guard let content = contentView(of: webView) else { return }
        let base: AnyClass = type(of: content)
        let baseName = NSStringFromClass(base)
        if baseName.hasSuffix(suffix) { return }
        let name = baseName + suffix
        let cls: AnyClass
        if let existing = NSClassFromString(name) {
            cls = existing
        } else {
            guard let made = objc_allocateClassPair(base, name, 0) else { return }
            let noView: @convention(block) (AnyObject) -> AnyObject? = { _ in nil }
            class_addMethod(
                made, NSSelectorFromString("inputAccessoryView"),
                imp_implementationWithBlock(noView), "@@:")
            // UITextSmartQuotesType.no, UITextSmartDashesType.no and
            // UITextSmartInsertDeleteType.no are all 1.
            let no: @convention(block) (AnyObject) -> Int = { _ in 1 }
            for getter in ["smartQuotesType", "smartDashesType", "smartInsertDeleteType"] {
                class_addMethod(made, NSSelectorFromString(getter), imp_implementationWithBlock(no), "q@:")
            }
            objc_registerClassPair(made)
            cls = made
        }
        object_setClass(content, cls)
    }
}

/// The WebView in SwiftUI.
struct PageView: UIViewRepresentable {
    let controller: WebController

    func makeUIView(context: Context) -> WKWebView { controller.webView }
    func updateUIView(_ view: WKWebView, context: Context) {}
}
