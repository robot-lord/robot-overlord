// Remote mode end to end inside the app's process, against the loopback
// host `cargo xtask app test-mac` starts (crates/web/examples/remote_stack.rs:
// fixture sessions, the real plugin and relay on 127.0.0.1, a fake
// overlord; it confirms pairings by itself): the engine with this Mac's
// enclave keys, the bundled page, a code pasted into it, the name offered
// as this Mac's, the host's list, the overlord's pane, a relay restart,
// and unpairing; then, through the server list, the host revoking this
// Mac (kept, unpaired) and "Pair again" replacing it. The same flows as
// rlordUITests' remote test, without the accessibility automation, so
// they run on every `test-mac`.

import AppKit
import WebKit
import XCTest

@testable import rlord

/// The loopback host: its control folder (`<name>.cmd` in, `<name>.done` out).
enum HostStack {
    static var control: String? {
        ProcessInfo.processInfo.environment["RLORD_STACK_CONTROL"].flatMap { $0.isEmpty ? nil : $0 }
    }

    static func require() throws -> String {
        guard let control else { throw XCTSkip("no loopback host (cargo xtask app test-mac starts one)") }
        return control
    }

    /// One command; the event it said.
    static func call(_ cmd: String) async throws -> [String: Any] {
        let dir = URL(fileURLWithPath: try require())
        let name = "mac-\(UUID().uuidString.prefix(8))"
        let done = dir.appendingPathComponent("\(name).done")
        try Data(cmd.utf8).write(to: dir.appendingPathComponent("\(name).cmd"))
        let end = Date().addingTimeInterval(60)
        while Date() < end {
            if let data = try? Data(contentsOf: done) {
                let ev = (try? JSONSerialization.jsonObject(with: data) as? [String: Any]) ?? [:]
                if ev["event"] as? String == "error" { throw XCTSkip("host: \(ev["message"] ?? "")") }
                return ev
            }
            try await Task.sleep(nanoseconds: 100_000_000)
        }
        XCTFail("the host never answered \(cmd)")
        throw CancellationError()
    }

    /// A web op, as the host's own page would call it.
    static func op(_ name: String, _ args: [String: Any] = [:]) async throws -> [String: Any] {
        let params: [String: Any] = ["op": name, "args": args, "via": "local", "page": "p0-macapp"]
        let json = String(data: try JSONSerialization.data(withJSONObject: params), encoding: .utf8)!
        let ev = try await call("rpc web.call \(json)")
        return ev["result"] as? [String: Any] ?? [:]
    }

    /// A fresh pairing code (`rlord relay pair --text`'s); with
    /// `lifetime`, the device expires that many seconds after it is
    /// confirmed (`--expires`).
    static func pairingCode(lifetime: Int? = nil) async throws -> String {
        let ev = try await call(lifetime.map { "pair-for \($0)" } ?? "pair")
        return try XCTUnwrap(ev["qr"] as? String)
    }
}

@MainActor
final class LiveRemoteTests: XCTestCase {
    var window: MainWindow!
    var mode: RemoteMode!
    var dir: URL!
    let native = FakeNative()

    override func tearDown() async throws {
        mode?.forget()
        window?.window.orderOut(nil)
        mode = nil
        window = nil
        if let dir { try? FileManager.default.removeItem(at: dir) }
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

    /// Type into the page's text field labelled `label` (as a user's paste
    /// lands: the field's value, then its input event).
    func fill(_ label: String, _ text: String) async throws {
        let web = try XCTUnwrap(mode.webView)
        _ = try await web.callAsyncJavaScript(
            """
            const f = [...document.querySelectorAll('label.field')]
              .find((l) => l.querySelector('.field-name')?.textContent === label)?.querySelector('input')
            f.value = text; f.dispatchEvent(new Event('input', { bubbles: true })); return 1
            """, arguments: ["label": label, "text": text], in: nil, contentWorld: .page)
    }

    func click(_ button: String) async throws {
        let web = try XCTUnwrap(mode.webView)
        _ = try await web.callAsyncJavaScript(
            "[...document.querySelectorAll('button')].find((b) => b.textContent.trim() === t).click(); return 1",
            arguments: ["t": button], in: nil, contentWorld: .page)
    }

    func connected() async throws -> Bool {
        // (The engine is live and the page's store is open.)
        try await js("return !!document.querySelector('.side .conn.conn-open')") as? Bool == true
            && mode.conn?.state == "live"
    }

    func testPairsByPasteThenWorksAndUnpairs() async throws {
        _ = try HostStack.require()
        dir = FileManager.default.temporaryDirectory.appendingPathComponent("rlord-remote-\(UUID().uuidString)")
        window = MainWindow()
        mode = RemoteMode(id: UUID().uuidString, dir: dir, deviceName: "live test mac", native: native)
        var conns: [ConnInfo] = []
        mode.onConn = { conns.append($0) }
        window.show(mode, server: "Pairing…")
        window.bringForward()
        mode.start()

        // The bundled page asks for a code.
        try await until("the pairing screen") {
            try await self.js("return !!document.querySelector('input[placeholder^=\"RLORD1\"]')") as? Bool == true
        }
        XCTAssertEqual(mode.screen, .page)
        let code = try await HostStack.pairingCode()
        try await fill("Pairing code", code)
        try await click("Pair")

        // The name offered is this Mac's (here, the one the test gave).
        try await until("the name step") {
            try await self.js("""
                return [...document.querySelectorAll('label.field')]
                  .find((l) => l.textContent.includes('A name for this Mac'))?.querySelector('input')?.value
                """) as? String == "live test mac"
        }
        try await click("Continue")

        // Confirmed on the host: its list, over the relay.
        try await until("the list") {
            try await self.js("""
                return [...document.querySelectorAll('.rows a.row .name')].some((n) => n.textContent === 'fixture session 0')
                """) as? Bool == true
        }
        try await until("connected") { try await self.connected() }
        XCTAssertEqual(mode.conn?.paired, true)
        XCTAssertNotNil(mode.conn?.host)
        // The engine's keys are in the keychain under this remote's label
        // (the vault's and the relay identity), none in its folder.
        let scope = mode.keyScope
        XCTAssertTrue(MacKeys.scopes().contains(scope))
        XCTAssertNotNil(try MacKeys.find(scope: scope, label: "vault"))
        XCTAssertFalse(FileManager.default.fileExists(atPath: mode.dir.appendingPathComponent("keys").path))

        // The overlord's pane opens (drawn under the page's policy).
        _ = try await js("location.hash = '#/overlord'; return 1")
        try await until("the overlord's pane") {
            try await self.js("""
                return !!document.querySelector('.overlord-modal .pane .xterm')
                  && !document.querySelector('.overlord-modal .pane-note')
                """) as? Bool == true
        }

        // Typed into with key events through the window: the overlord
        // answers.
        _ = try await js("""
            const b = [...document.querySelectorAll('.overlord-modal .control-bar button')]
              .find((x) => x.textContent.includes('Take over'))
            b?.click(); return 1
            """)
        try await until("the terminal has the focus") {
            try await self.js("""
                document.querySelector('.overlord-modal .pane .xterm-helper-textarea')?.focus()
                return document.activeElement?.classList.contains('xterm-helper-textarea')
                """) as? Bool == true
        }
        let word = "macremote\(Int.random(in: 1000...9999))"
        window.window.makeFirstResponder(try XCTUnwrap(mode.webView))
        for c in word + "\r" {
            for type in [NSEvent.EventType.keyDown, .keyUp] {
                let e = NSEvent.keyEvent(
                    with: type, location: .zero, modifierFlags: [], timestamp: 0,
                    windowNumber: window.window.windowNumber, context: nil, characters: String(c),
                    charactersIgnoringModifiers: String(c), isARepeat: false, keyCode: c == "\r" ? 36 : 0)!
                NSApp.sendEvent(e)
            }
        }
        let snap = try await HostStack.op("snapshot")
        let overlord = try XCTUnwrap((snap["overlord"] as? [String: Any])?["id"] as? String)
        try await until("the overlord answers", 30) {
            let m = try await HostStack.op("session.messages", ["ref": overlord])
            let texts = (m["messages"] as? [[String: Any]] ?? []).compactMap { $0["text"] as? String }
            return texts.contains("Fake overlord here: you said \"\(word)\".")
        }

        // The relay restarts: the page comes back by itself.
        _ = try await HostStack.call("restart-relay")
        try await until("back after a relay restart", 60) { try await self.connected() }

        // Unpair: the host forgets this Mac, and the engine says so.
        mode.unpair()
        try await until("unpaired") { self.mode.conn?.state == "unpaired" }
        XCTAssertTrue(conns.contains { $0.paired })
        // Forgotten here: its keys leave the keychain.
        mode.forget()
        XCTAssertFalse(MacKeys.scopes().contains(scope))
    }

    /// The page's pairing by paste: a fresh code, Pair, then Continue on
    /// the name offered.
    func pairThroughPage(lifetime: Int? = nil) async throws {
        try await until("the pairing screen") {
            try await self.js("return !!document.querySelector('input[placeholder^=\"RLORD1\"]')") as? Bool == true
        }
        try await fill("Pairing code", try await HostStack.pairingCode(lifetime: lifetime))
        try await click("Pair")
        try await until("the name step") {
            try await self.js("""
                return !![...document.querySelectorAll('label.field')]
                  .find((l) => l.textContent.includes('A name for this Mac'))
                """) as? Bool == true
        }
        try await click("Continue")
    }

    /// The host revokes this Mac: the server list keeps it, marked
    /// unpaired, its page replaced by the unpaired screen. "Pair again"
    /// pairs by code under its name and takes its place; the old one's
    /// folder and keys go.
    func testARevokedComputerStaysUntilPairedAgain() async throws {
        _ = try HostStack.require()
        dir = FileManager.default.temporaryDirectory.appendingPathComponent("rlord-servers-\(UUID().uuidString)")
        window = MainWindow()
        let name = "live servers mac \(Int.random(in: 1000...9999))"
        let native = self.native
        let s = Servers(window: window, data: dir) { id, folder in
            RemoteMode(id: id, dir: folder, deviceName: name, native: native)
        }
        defer {
            for r in s.list.remotes { (s.mode(.remote(r.id)) as? RemoteMode)?.forget() }
            if let p = s.pairing { (s.mode(.remote(p)) as? RemoteMode)?.forget() }
        }
        window.bringForward()

        s.pairNew()
        mode = try XCTUnwrap(s.mode(s.shown) as? RemoteMode)
        try await pairThroughPage()
        try await until("listed") { s.list.remotes.count == 1 && s.pairing == nil }
        let old = try XCTUnwrap(s.list.remotes.first)
        let oldMode = try XCTUnwrap(mode)
        let oldScope = oldMode.keyScope
        try await until("connected") { try await self.connected() }

        // Revoked on the host (`rlord relay revoke`).
        let st = try await HostStack.call("status")
        let devices = ((st["status"] as? [String: Any])?["devices"] as? [[String: Any]]) ?? []
        let mine = devices.filter { $0["name"] as? String == name }.compactMap { $0["id"] as? String }
        XCTAssertFalse(mine.isEmpty, "\(devices)")
        for d in mine {
            let args = String(data: try JSONSerialization.data(withJSONObject: ["device": d]), encoding: .utf8)!
            _ = try await HostStack.call("rpc relay.revoke \(args)")
        }
        try await until("kept, unpaired", 60) { s.list.remotes.first?.unpaired == true }
        XCTAssertEqual(oldMode.screen, .unpaired(old.name))
        XCTAssertNil(oldMode.webView)
        XCTAssertEqual(s.list.remotes.map(\.id), [old.id])
        XCTAssertEqual(ServerList.load(dir.appendingPathComponent("servers.json")).remotes.first?.unpaired, true)
        XCTAssertTrue(FileManager.default.fileExists(atPath: oldMode.dir.path))

        // Pair again: a new pairing under its name, which replaces it.
        s.pairAgain(old.id)
        let p = try XCTUnwrap(s.pairing)
        XCTAssertEqual(window.server, old.name)
        mode = try XCTUnwrap(s.mode(.remote(p)) as? RemoteMode)
        try await pairThroughPage()
        try await until("paired again") { s.list.remotes.map(\.id) == [p] && s.pairing == nil }
        XCTAssertEqual(s.list.remotes.first?.unpaired, false)
        XCTAssertEqual(s.list.chosen, p)
        XCTAssertFalse(FileManager.default.fileExists(atPath: oldMode.dir.path))
        XCTAssertFalse(MacKeys.scopes().contains(oldScope))
        try await until("connected again") { try await self.connected() }

        // The user's Unpair still removes it.
        s.unpairConfirmed(p)
        try await until("unpaired by the user", 20) { s.list.remotes.isEmpty }
        mode = nil
    }

    /// The host paired this Mac for a while: once that ends the host
    /// refuses it as if revoked, so it stays listed with the unpaired
    /// screen ("Pair again", "Remove"), saying the pairing expired (the
    /// engine kept the hello's `expires_at`), and Remove forgets it.
    func testAnExpiredComputerShowsTheUnpairedScreen() async throws {
        _ = try HostStack.require()
        dir = FileManager.default.temporaryDirectory.appendingPathComponent("rlord-servers-\(UUID().uuidString)")
        window = MainWindow()
        let name = "live expiring mac \(Int.random(in: 1000...9999))"
        let native = self.native
        let s = Servers(window: window, data: dir) { id, folder in
            RemoteMode(id: id, dir: folder, deviceName: name, native: native)
        }
        defer {
            for r in s.list.remotes { (s.mode(.remote(r.id)) as? RemoteMode)?.forget() }
            if let p = s.pairing { (s.mode(.remote(p)) as? RemoteMode)?.forget() }
        }
        window.bringForward()

        s.pairNew()
        mode = try XCTUnwrap(s.mode(s.shown) as? RemoteMode)
        let m = try XCTUnwrap(mode)
        // Long enough to see it connected first, on a slow machine too.
        try await pairThroughPage(lifetime: 15)
        try await until("listed") { s.list.remotes.count == 1 && s.pairing == nil }
        let entry = try XCTUnwrap(s.list.remotes.first)
        try await until("connected") { try await self.connected() }

        // Its time runs out on the host: the unpaired screen, expired.
        try await until("kept, unpaired", 60) { s.list.remotes.first?.unpaired == true }
        XCTAssertEqual(m.screen, .unpaired(entry.name, expired: true))
        XCTAssertEqual(s.list.remotes.first?.expired, true)
        XCTAssertNil(m.webView)
        let st = try await HostStack.call("status")
        let devices = ((st["status"] as? [String: Any])?["devices"] as? [[String: Any]]) ?? []
        let mine = devices.filter { $0["name"] as? String == name }
        XCTAssertEqual(mine.first?["expired"] as? Bool, true, "\(devices)")

        // Remove: forgotten here (the host keeps it listed as expired
        // until its user removes it there).
        s.remove(entry.id)
        try await until("removed", 20) { s.list.remotes.isEmpty }
        XCTAssertFalse(FileManager.default.fileExists(atPath: m.dir.path))
        mode = nil
        for d in mine.compactMap({ $0["id"] as? String }) {
            let args = String(data: try JSONSerialization.data(withJSONObject: ["device": d]), encoding: .utf8)!
            _ = try await HostStack.call("rpc relay.revoke \(args)")
        }
    }
}
