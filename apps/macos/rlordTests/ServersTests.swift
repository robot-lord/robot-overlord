// The server list's choices with stand-in remotes (no engine, no page):
// which pairing survives what, what a revoked computer leaves, and a
// notification's route held until the page listens. Never this Mac's
// own rlord: no test here shows local mode.

import AppKit
import WebKit
import XCTest

@testable import rlord

/// A paired computer's mode, recorded.
@MainActor
final class FakeRemote: RemoteTarget {
    let id: String
    let dir: URL
    var target: Target { .remote(id) }
    var webView: WKWebView? { nil }
    var screen: Screen = .looking
    var onChange: (() -> Void)?
    var onConn: ((ConnInfo) -> Void)?
    var routes: [String] = []
    var scanned: [String] = []
    var unpairs = 0
    var forgotten = false

    init(id: String, dir: URL) {
        self.id = id
        self.dir = dir
    }

    func start() {}
    func stop() {}
    func retry() {}
    func open(route: String) { routes.append(route) }
    func scan(_ code: String) { scanned.append(code) }
    func unpair() { unpairs += 1 }
    func forget() { forgotten = true }

    /// The engine's `conn`.
    func say(_ state: String, host: String? = nil) { onConn?(ConnInfo(state: state, host: host)) }
}

@MainActor
final class ServersTests: XCTestCase {
    var dir: URL!
    var made: [String: FakeRemote] = [:]
    let a = UUID().uuidString
    let b = UUID().uuidString

    override func setUp() {
        dir = FileManager.default.temporaryDirectory.appendingPathComponent("rlord-servers-\(UUID().uuidString)")
    }

    override func tearDown() {
        try? FileManager.default.removeItem(at: dir)
    }

    /// Servers over `dir`, with remotes `a` and `b` listed and `a` chosen.
    func servers() -> Servers {
        ServerList(chosen: a, remotes: [RemoteInfo(id: a, name: "studio"), RemoteInfo(id: b, name: "attic")])
            .save(dir.appendingPathComponent("servers.json"))
        return Servers(window: MainWindow(), data: dir) { [unowned self] id, folder in
            let r = FakeRemote(id: id, dir: folder)
            made[id] = r
            return r
        }
    }

    func menuTitles(_ s: Servers) -> [String] {
        let m = NSMenu(title: "Server")
        s.menuNeedsUpdate(m)
        return m.items.map(\.title)
    }

    /// Only the user's choice in the menu drops a pairing left before it
    /// finished: a notification's click for another server keeps it.
    func testANotificationKeepsAPairingTheMenuDropsIt() throws {
        let s = servers()
        s.show(.remote(a))
        s.pairNew()
        let p = try XCTUnwrap(s.pairing)
        XCTAssertEqual(s.shown, .remote(p))

        s.open(route: "#/s/alpha", server: a)
        XCTAssertEqual(s.shown, .remote(a))
        XCTAssertEqual(made[a]?.routes, ["#/s/alpha"])
        XCTAssertEqual(s.pairing, p)
        XCTAssertEqual(made[p]?.forgotten, false)
        XCTAssertTrue(menuTitles(s).contains("Pairing…"))

        // Back to it from the menu: still the same pairing.
        s.choose(.remote(p))
        XCTAssertEqual(s.pairing, p)
        XCTAssertEqual(made[p]?.forgotten, false)

        // Another server from the menu: the pairing goes.
        s.choose(.remote(b))
        XCTAssertNil(s.pairing)
        XCTAssertEqual(made[p]?.forgotten, true)
        XCTAssertFalse(menuTitles(s).contains("Pairing…"))
    }

    /// A computer that revoked this Mac goes from the list as an unpaired
    /// one does, its files with it, and the window moves on.
    func testARevokedComputerIsDropped() throws {
        let s = servers()
        s.show(.remote(b))
        s.show(.remote(a))
        let ra = try XCTUnwrap(made[a])
        ra.say("live", host: "studio")
        XCTAssertEqual(s.list.remotes.map(\.id), [a, b])

        ra.say("revoked", host: "studio")
        XCTAssertTrue(ra.forgotten)
        XCTAssertEqual(s.list.remotes.map(\.id), [b])
        XCTAssertEqual(s.shown, .remote(b))
        XCTAssertFalse(menuTitles(s).contains("studio"))
        let saved = ServerList.load(dir.appendingPathComponent("servers.json"))
        XCTAssertEqual(saved.remotes.map(\.id), [b])

        // Revoked is never paired, whatever host it names.
        XCTAssertFalse(ConnInfo(state: "revoked", host: "studio").paired)
    }

    /// A pairing that is refused (`revoked` before it is listed) isn't
    /// listed, and stays for the user to try again or leave.
    func testARefusedPairingIsNotListed() throws {
        let s = servers()
        s.show(.remote(a))
        s.pairNew()
        let p = try XCTUnwrap(s.pairing)
        made[p]?.say("revoked")
        XCTAssertEqual(s.list.remotes.map(\.id), [a, b])
        XCTAssertEqual(s.pairing, p)
    }

    /// A route waits for a page that isn't listening, the latest click's,
    /// and goes once.
    func testARouteWaitsForThePage() {
        var h = RouteHold()
        XCTAssertNil(h.open("#/s/one", ready: false))
        XCTAssertNil(h.open("#/s/two", ready: false))
        XCTAssertEqual(h.ready(), "#/s/two")
        XCTAssertNil(h.ready())
        XCTAssertEqual(h.open("#/overlord", ready: true), "#/overlord")
        XCTAssertNil(h.ready())
    }

    /// An id that isn't the app's (a UUID) is refused, not given a stand-in.
    func testARemoteWithABadIdIsRefused() {
        let folder = dir.appendingPathComponent("bad")
        let m = RemoteMode(id: "not-a-uuid", dir: folder, deviceName: "test mac", native: FakeNative())
        m.start()
        guard case .failed(let why, _) = m.screen else { return XCTFail("\(m.screen)") }
        XCTAssertTrue(why.contains("damaged"), why)
        XCTAssertNil(m.webView)
        XCTAssertFalse(FileManager.default.fileExists(atPath: folder.path))
    }
}

/// A notification's click before the remote page is up (a cold launch):
/// the route waits, then the page goes there once it listens. The bundled
/// page, unpaired (no host needed).
@MainActor
final class HeldRouteTests: XCTestCase {
    func testAClickBeforeThePageIsUpReachesIt() async throws {
        try XCTSkipIf(MacKeys.group == nil, MacKeys.unsigned)
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent("rlord-held-\(UUID().uuidString)")
        let mode = RemoteMode(id: UUID().uuidString, dir: dir, deviceName: "test mac", native: FakeNative())
        let window = MainWindow()
        defer {
            mode.forget()
            window.window.orderOut(nil)
            try? FileManager.default.removeItem(at: dir)
        }
        window.show(mode, server: "Pairing…")
        mode.open(route: "#/s/alpha")
        mode.start()
        let end = Date().addingTimeInterval(30)
        var hash: String?
        while Date() < end {
            if let web = mode.webView {
                hash = try? await web.callAsyncJavaScript(
                    "return location.hash", arguments: [:], in: nil, contentWorld: .page) as? String
                if hash == "#/s/alpha" { break }
            }
            try await Task.sleep(nanoseconds: 150_000_000)
        }
        XCTAssertEqual(hash, "#/s/alpha")
    }
}
