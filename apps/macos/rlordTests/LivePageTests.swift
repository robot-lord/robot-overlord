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
        try await Task.sleep(nanoseconds: 500_000_000)
        XCTAssertTrue(page.webView === before)
        let origin = try await js("return location.origin") as? String
        XCTAssertEqual(origin, page.url.origin)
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
