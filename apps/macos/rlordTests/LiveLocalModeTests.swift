// Local mode end to end inside the app's process, against the demo rlord
// `cargo xtask app test-mac` starts (never this Mac's own): the window
// shows the page and it works (a pane opens, typing reaches the agent), a
// rotated token and a stopped plugin each come back with no step from the
// user, the screens for no rlord and no plugin show their step, and Cmd-W
// closes the window. The same flows as rlordUITests, without the
// accessibility automation macOS asks the user to authorise
// (`automationmodetool`), so they run on every `test-mac`.

import AppKit
import WebKit
import XCTest

@testable import rlord

/// The demo `test-mac` started: its environment (with `RLORD_BIN`).
enum Demo {
    static var env: [String: String]? {
        let raw = ProcessInfo.processInfo.environment["RLORD_APP_ENV"] ?? ""
        guard let env = try? JSONSerialization.jsonObject(with: Data(raw.utf8)) as? [String: String],
              env["RLORD_BIN"] != nil
        else { return nil }
        return env
    }

    static func require() throws -> [String: String] {
        guard let env else { throw XCTSkip("no demo rlord (cargo xtask app test-mac starts one)") }
        return env
    }

    /// The demo's rlord, run.
    @discardableResult
    static func rlord(_ args: [String]) async throws -> RunResult {
        let env = try require()
        let r = await Rlord.run(env["RLORD_BIN"]!, args, timeout: 60, env: env)
        XCTAssertEqual(r.status, 0, "rlord \(args.joined(separator: " ")): \(r.stderr)")
        return r
    }

    /// Every pane of the demo's own tmux server.
    static func screens() async throws -> String {
        let env = try require()
        let socket = try XCTUnwrap(env["RLORD_TMUX_SOCKET"])
        let list = await Rlord.run(
            "/usr/bin/env", ["tmux", "-L", socket, "list-panes", "-a", "-F", "#{pane_id}"], timeout: 10,
            env: env)
        var out = ""
        for id in list.stdout.split(separator: "\n") {
            out += await Rlord.run(
                "/usr/bin/env", ["tmux", "-L", socket, "capture-pane", "-p", "-t", String(id)], timeout: 10,
                env: env
            ).stdout
        }
        return out
    }
}

@MainActor
final class LiveLocalModeTests: XCTestCase {
    var window: MainWindow!
    var mode: LocalMode!

    override func tearDown() async throws {
        mode?.stop()
        window?.window.orderOut(nil)
        mode = nil
        window = nil
    }

    func start(rlord: String? = nil) throws {
        var env = try Demo.require()
        if let rlord { env["RLORD_BIN"] = rlord }
        window = MainWindow()
        mode = LocalMode(env: env)
        window.show(mode)
        window.bringForward()
        mode.start()
    }

    func js(_ body: String) async throws -> Any? {
        guard let web = mode.webView else { return nil }
        return try await web.callAsyncJavaScript(body, arguments: [:], in: nil, contentWorld: .page)
    }

    func until(_ what: String, _ seconds: TimeInterval = 30, _ check: @escaping () async throws -> Bool)
        async throws
    {
        let end = Date().addingTimeInterval(seconds)
        while Date() < end {
            if (try? await check()) == true { return }
            try await Task.sleep(nanoseconds: 150_000_000)
        }
        XCTFail("timed out: \(what)")
        throw CancellationError()
    }

    func connected() async throws -> Bool {
        try await js("return document.querySelector('.conn')?.textContent") as? String == "connected"
    }

    func testThePageShowsAndWorks() async throws {
        try start()
        try await until("the page connects") { try await self.connected() }
        XCTAssertEqual(mode.screen, .page)
        XCTAssertTrue(window.window.contentView?.subviews.contains { $0 === self.mode.webView } ?? false)
        // A session's pane opens.
        _ = try await js("""
            const row = [...document.querySelectorAll('.rows a.row')]
              .find((r) => r.querySelector('.name')?.textContent === 'flaky-login-test')
            row.click(); return 1
            """)
        try await until("the pane opens") {
            try await self.js("""
                return document.querySelector('.main > .view .line h1')?.textContent === 'flaky-login-test'
                  && !!document.querySelector('.main .pane .xterm')
                  && !document.querySelector('.main .pane .pane-note')
                """) as? Bool == true
        }
        // Take it over if it's held elsewhere, then type with real key
        // events through the window.
        _ = try await js("""
            const b = [...document.querySelectorAll('.main .control-bar button')]
              .find((x) => x.textContent.includes('Take over'))
            b?.click(); return 1
            """)
        try await until("the terminal has the focus") {
            try await self.js("""
                document.querySelector('.main .pane .xterm-helper-textarea')?.focus()
                return document.activeElement?.classList.contains('xterm-helper-textarea')
                """) as? Bool == true
        }
        let word = "macapp\(Int.random(in: 1000...9999))"
        let web = try XCTUnwrap(mode.webView)
        window.window.makeFirstResponder(web)
        for c in word {
            for type in [NSEvent.EventType.keyDown, .keyUp] {
                let e = NSEvent.keyEvent(
                    with: type, location: .zero, modifierFlags: [], timestamp: 0,
                    windowNumber: window.window.windowNumber, context: nil, characters: String(c),
                    charactersIgnoringModifiers: String(c), isARepeat: false, keyCode: 0)!
                NSApp.sendEvent(e)
            }
        }
        try await until("typing reaches the agent's pane", 15) {
            try await Demo.screens().contains(word)
        }
    }

    func testARotatedTokenComesBackByItself() async throws {
        try start()
        try await until("the page connects") { try await self.connected() }
        let first = mode.webView
        try await Demo.rlord(["web", "new-token"])
        // The page is refused, asks the shell, and a new page loads with
        // the new token.
        try await until("a new page connects") {
            guard self.mode.webView !== first else { return false }
            return try await self.connected()
        }
        XCTAssertEqual(mode.screen, .page)
    }

    func testAStoppedPluginComesBackByItself() async throws {
        try start()
        try await until("the page connects") { try await self.connected() }
        let first = mode.webView
        try await Demo.rlord(["web", "stop"])
        try await until("the page notices", 15) {
            try await self.js("return document.querySelector('.conn')?.textContent") as? String
                == "disconnected, retrying…"
        }
        // After a few seconds closed the page asks the shell, whose `rlord
        // web url` starts the plugin again.
        try await until("the page comes back", 45) {
            guard self.mode.webView !== first else { return false }
            return try await self.connected()
        }
    }

    func testNoRlordShowsHowToInstallIt() async throws {
        try start(rlord: "/nonexistent/rlord")
        try await until("the screen") {
            if case .noRlord = self.mode.screen { return true }
            return false
        }
        XCTAssertEqual(mode.screen, .noRlord(tried: ["/nonexistent/rlord"]))
        XCTAssertNil(mode.webView)
    }

    func testNoPluginOffersToInstallIt() async throws {
        let fake = try XCTUnwrap(ProcessInfo.processInfo.environment["RLORD_FAKE_NO_PLUGIN"])
        try start(rlord: fake)
        try await until("the screen") {
            if case .noPlugin = self.mode.screen { return true }
            return false
        }
        XCTAssertEqual(mode.screen, .noPlugin("the web plugin is not installed (a test stand-in)"))
    }

    /// The user's call 4: Cmd-W is the standard close; the window hides,
    /// the app keeps running. (Which window a key reaches is AppKit's; a
    /// hosted test's key window may be the host's, so the menu item's
    /// action is sent to this one. rlordUITests types the key itself.)
    func testCmdWClosesTheWindow() async throws {
        try start()
        try await until("the page connects") { try await self.connected() }
        let close = try XCTUnwrap(
            MainMenu.make().items.flatMap { $0.submenu?.items ?? [] }.first {
                $0.keyEquivalent == "w" && $0.keyEquivalentModifierMask == .command
            })
        XCTAssertEqual(close.title, "Close")
        XCTAssertTrue(NSApp.sendAction(try XCTUnwrap(close.action), to: window.window, from: close))
        try await until("the window closes", 5) { !self.window.window.isVisible }
        XCTAssertFalse(AppDelegate().applicationShouldTerminateAfterLastWindowClosed(NSApp))
        // The same window comes back (the Dock icon's reopen).
        window.bringForward()
        XCTAssertTrue(window.window.isVisible)
    }
}
