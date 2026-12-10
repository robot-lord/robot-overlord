// The plugin's real page, loaded the way local mode loads it, checked from
// inside: it runs, it reaches its own origin, it reaches nothing else, and
// it has the shell's handler but never the engine's. Against the demo
// rlord `cargo xtask app test-mac` starts (its environment in
// RLORD_APP_ENV); skipped without one (`test-mac --unit`).

import AppKit
import WebKit
import XCTest

@testable import rlord

@MainActor
final class LivePageTests: XCTestCase {
    var page: LocalPage!
    var window: NSWindow!
    var reauths = 0
    /// Links the page handed to the browser (never opened in a test).
    var opened: [String] = []

    override func setUp() async throws {
        let raw = ProcessInfo.processInfo.environment["RLORD_APP_ENV"] ?? ""
        guard let env = try? JSONSerialization.jsonObject(with: Data(raw.utf8)) as? [String: String],
              let bin = env["RLORD_BIN"]
        else { throw XCTSkip("no demo rlord (cargo xtask app test-mac starts one)") }
        guard case .page(let url, _) = await Rlord.webURL(bin, env: env) else {
            return XCTFail("the demo's `rlord web url --json` gave no page")
        }
        page = LocalPage(url: url)
        window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 900, height: 600), styleMask: [.titled],
            backing: .buffered, defer: false)
        page.onWebView = { [weak self] web in
            web.frame = self?.window.contentView?.bounds ?? .zero
            self?.window.contentView?.addSubview(web)
        }
        page.onReauth = { [weak self] in self?.reauths += 1 }
        page.openLink = { [weak self] in self?.opened.append($0.absoluteString) }
        page.start()
        // (The web view's first, empty document is "complete" too: wait for
        // the page's own origin.)
        let origin = url.origin
        try await until("the page is up") {
            try await self.js("return location.origin + ' ' + document.readyState") as? String
                == "\(origin) complete"
        }
    }

    override func tearDown() async throws {
        page?.stop()
        page = nil
        window = nil
    }

    func js(_ body: String) async throws -> Any? {
        guard let web = page.webView else { return nil }
        return try await web.callAsyncJavaScript(body, arguments: [:], in: nil, contentWorld: .page)
    }

    func until(_ what: String, _ check: @escaping () async throws -> Bool) async throws {
        let end = Date().addingTimeInterval(20)
        while Date() < end {
            if (try? await check()) == true { return }
            try await Task.sleep(nanoseconds: 100_000_000)
        }
        XCTFail("timed out: \(what)")
        throw CancellationError()
    }

    func testThePageLoadsAndConnects() async throws {
        let origin = try await js("return location.origin") as? String
        XCTAssertEqual(origin, page.url.origin)
        try await until("the page connects") {
            try await self.js("return document.querySelector('.conn')?.textContent") as? String == "connected"
        }
        // The token is taken out of the address bar.
        let hash = try await js("return location.hash") as? String
        XCTAssertFalse(hash?.contains(page.url.token) ?? true)
    }

    func testOnlyTheShellsHandlerIsThere() async throws {
        let shell = try await js("return typeof window.webkit?.messageHandlers?.rlordShell") as? String
        XCTAssertEqual(shell, "object")
        let engine = try await js("return typeof window.webkit?.messageHandlers?.rlord") as? String
        XCTAssertEqual(engine, "undefined")
    }

    func testItReachesItsOwnOriginAndNothingElse() async throws {
        let own = try await js("""
            try { const r = await fetch('/'); return 'reached ' + r.status }
            catch (e) { return 'blocked: ' + e.name }
            """) as? String
        XCTAssertEqual(own, "reached 200")
        for url in ["http://127.0.0.1:9/", "http://localhost:\(page.url.port)/", "https://example.com/"] {
            let r = try await js("""
                try { await fetch(\(quoted(url))); return 'reached' }
                catch (e) { return 'blocked: ' + e.name }
                """) as? String
            XCTAssertTrue(r?.hasPrefix("blocked") ?? false, "\(url): \(r ?? "nil")")
        }
        let ws = try await js("""
            return await new Promise((done) => {
              let s
              try { s = new WebSocket('ws://127.0.0.1:9/') } catch (e) { return done('blocked: ' + e.name) }
              s.onopen = () => done('reached')
              s.onerror = () => done('blocked')
              setTimeout(() => done('blocked: timeout'), 5000)
            })
            """) as? String
        XCTAssertTrue(ws?.hasPrefix("blocked") ?? false, ws ?? "nil")
    }

    func testANavigationElsewhereIsRefused() async throws {
        let before = page.webView
        _ = try await js("location.href = 'http://localhost:\(page.url.port)/'; return 1")
        // Not even on the user's gesture: a script moving the page isn't a
        // link the user opened.
        try await gesture("location.href = 'https://example.com/'")
        try await Task.sleep(nanoseconds: 500_000_000)
        XCTAssertTrue(page.webView === before)
        let origin = try await js("return location.origin") as? String
        XCTAssertEqual(origin, page.url.origin)
        XCTAssertEqual(opened, [])
    }

    /// Web links go to the default browser (the terminal's `window.open`, a
    /// new-window link, a plain link); the web view stays on its page, and
    /// nothing but http(s) is handed over.
    func testWebLinksOpenInTheBrowser() async throws {
        let before = page.webView
        try await gesture("window.open('https://example.com/a', '_blank', 'noopener,noreferrer')")
        try await until("window.open reaches the browser") { self.opened == ["https://example.com/a"] }
        try await gesture("window.open('https://example.com/b')")
        for (i, target) in ["_blank", ""].enumerated() {
            try await gesture(click("http://example.com/\(i)", target: target))
        }
        try await until("the links reach the browser") { self.opened.count == 4 }
        XCTAssertEqual(
            opened,
            ["https://example.com/a", "https://example.com/b", "http://example.com/0", "http://example.com/1"])
        for bad in ["file:///etc/passwd", "rlord-app://page/", "mailto:a@example.com"] {
            try await gesture("window.open(\(quoted(bad)), '_blank')")
            try await gesture(click(bad, target: "_blank"))
            try await gesture(click(bad, target: ""))
        }
        // Without the user's gesture a script opens nothing. (A script the
        // test runs counts as one, and a timer under a second inherits it.)
        _ = try await js("setTimeout(() => window.open('https://example.com/nogesture'), 1500); return 1")
        try await Task.sleep(nanoseconds: 2_500_000_000)
        XCTAssertEqual(opened.count, 4, "\(opened)")
        XCTAssertTrue(page.webView === before)
        let origin = try await js("return location.origin") as? String
        XCTAssertEqual(origin, page.url.origin)
    }

    /// A script that clicks a link to `href` (in a new window when `target`
    /// is `_blank`).
    private func click(_ href: String, target: String) -> String {
        """
        const a = document.createElement('a')
        a.href = \(quoted(href))
        if (\(quoted(target))) a.target = \(quoted(target))
        document.body.append(a)
        a.click()
        a.remove()
        """
    }

    /// Run `body` in the page on the user's gesture: a real key event sent
    /// through the window, caught before the page's own keys see it, as a
    /// user's click on a link would be.
    private func gesture(_ body: String) async throws {
        _ = try await js("""
            if (!window.__testKey) {
              window.__testKey = true
              window.addEventListener('keydown', (e) => {
                if (e.key !== 'q' || !window.__act) return
                e.preventDefault()
                e.stopImmediatePropagation()
                const f = window.__act
                window.__act = null
                f()
              }, true)
            }
            window.__act = () => { \(body) }
            document.activeElement?.blur?.()
            return 1
            """)
        let web = try XCTUnwrap(page.webView)
        window.makeKeyAndOrderFront(nil)
        window.makeFirstResponder(web)
        for type in [NSEvent.EventType.keyDown, .keyUp] {
            let e = NSEvent.keyEvent(
                with: type, location: .zero, modifierFlags: [], timestamp: 0,
                windowNumber: window.windowNumber, context: nil, characters: "q",
                charactersIgnoringModifiers: "q", isARepeat: false, keyCode: 12)!
            window.sendEvent(e)
        }
        try await until("the page takes the key") {
            try await self.js("return window.__act === null") as? Bool == true
        }
    }

    func testReauthReachesTheShellAndNothingElseDoes() async throws {
        _ = try await js(
            #"window.webkit.messageHandlers.rlordShell.postMessage('{"type":"hello"}'); return 1"#)
        _ = try await js(
            #"window.webkit.messageHandlers.rlordShell.postMessage('{"type":"reauth","why":"closed"}'); return 1"#)
        try await until("the shell hears reauth") { self.reauths == 1 }
    }

    private func quoted(_ s: String) -> String {
        let data = try! JSONSerialization.data(withJSONObject: [s])
        return String(String(decoding: data, as: UTF8.self).dropFirst().dropLast())
    }
}
