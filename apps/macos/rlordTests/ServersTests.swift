// The server list's choices with stand-in remotes (no engine, no page):
// which pairing survives what, a computer that unpaired this Mac kept
// with "Pair again" and "Remove", and a notification's route held until
// the page listens. Never this Mac's
// own rlord: no test here shows local mode.

import AppKit
import SwiftUI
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
    var started = false

    init(id: String, dir: URL) {
        self.id = id
        self.dir = dir
    }

    func start() { started = true }
    func stop() {}
    func retry() {}
    func open(route: String) { routes.append(route) }
    func scan(_ code: String) { scanned.append(code) }
    func unpair() { unpairs += 1 }
    func forget() { forgotten = true }
    func showUnpaired(_ name: String, expired: Bool) {
        screen = .unpaired(name, expired: expired)
        onChange?()
    }

    /// The engine's `conn`.
    func say(_ state: String, host: String? = nil, expired: Bool = false) {
        onConn?(ConnInfo(state: state, host: host, expired: expired))
    }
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

    /// A computer that revoked or unpaired this Mac from its side stays
    /// listed, marked unpaired (kept across launches), its page replaced
    /// by the unpaired screen; nothing of it is wiped.
    func testAComputerThatUnpairedThisMacIsKept() throws {
        for state in ["revoked", "unpaired"] {
            made = [:]
            let s = servers()
            s.show(.remote(b))
            s.show(.remote(a))
            let ra = try XCTUnwrap(made[a])
            ra.say("live", host: "studio")
            XCTAssertTrue(menuTitles(s).contains("Unpair studio…"))

            ra.say(state, host: "studio")
            XCTAssertFalse(ra.forgotten, state)
            XCTAssertEqual(ra.screen, .unpaired("studio"), state)
            XCTAssertEqual(s.list.remotes.map(\.id), [a, b])
            XCTAssertEqual(s.list.remotes.map(\.unpaired), [true, false])
            XCTAssertEqual(s.shown, .remote(a))
            let titles = menuTitles(s)
            XCTAssertTrue(titles.contains("studio (unpaired)"), "\(titles)")
            XCTAssertFalse(titles.contains { $0.hasPrefix("Unpair") }, "\(titles)")
            let saved = ServerList.load(dir.appendingPathComponent("servers.json"))
            XCTAssertEqual(saved.remotes.map(\.unpaired), [true, false])

            // The next launch: still unpaired, its engine never started.
            made = [:]
            let again = Servers(window: MainWindow(), data: dir) { [unowned self] id, folder in
                let r = FakeRemote(id: id, dir: folder)
                made[id] = r
                return r
            }
            _ = again.mode(.remote(a))
            _ = again.mode(.remote(b))
            XCTAssertEqual(made[a]?.screen, .unpaired("studio"))
            XCTAssertEqual(made[a]?.started, false)
            XCTAssertEqual(made[b]?.started, true)
            try? FileManager.default.removeItem(at: dir)
        }
        // Revoked is never paired, whatever host it names.
        XCTAssertFalse(ConnInfo(state: "revoked", host: "studio").paired)
    }

    /// Revoked because its pairing expired: the unpaired screen says so,
    /// across launches too; a plain revoke doesn't.
    func testAnExpiredPairingSaysSo() throws {
        let s = servers()
        s.show(.remote(a))
        let ra = try XCTUnwrap(made[a])
        ra.say("live", host: "studio")
        ra.say("revoked", host: "studio", expired: true)
        XCTAssertEqual(ra.screen, .unpaired("studio", expired: true))
        XCTAssertEqual(s.list.remotes.first { $0.id == a }?.expired, true)
        let saved = ServerList.load(dir.appendingPathComponent("servers.json"))
        XCTAssertEqual(saved.remotes.first { $0.id == a }?.expired, true)
        made = [:]
        let again = Servers(window: MainWindow(), data: dir) { [unowned self] id, folder in
            let r = FakeRemote(id: id, dir: folder)
            made[id] = r
            return r
        }
        _ = again.mode(.remote(a))
        XCTAssertEqual(made[a]?.screen, .unpaired("studio", expired: true))
        // The other one, revoked before any expiry: the revoked wording.
        _ = again.mode(.remote(b))
        let rb = try XCTUnwrap(made[b])
        rb.say("live", host: "attic")
        rb.say("revoked", host: "attic")
        XCTAssertEqual(rb.screen, .unpaired("attic"))
    }

    /// An unpaired `conn` before this run saw it paired (its files failed
    /// to open) marks nothing.
    func testAnUnpairedEngineNeverSeenPairedIsLeft() throws {
        let s = servers()
        s.show(.remote(a))
        made[a]?.say("unpaired")
        XCTAssertEqual(s.list.remotes.map(\.unpaired), [false, false])
        XCTAssertNotEqual(made[a]?.screen, .unpaired("studio"))
    }

    /// The user's own Unpair (after the confirm) still removes it.
    func testTheUsersUnpairRemovesIt() throws {
        let s = servers()
        s.show(.remote(a))
        let ra = try XCTUnwrap(made[a])
        ra.say("live", host: "studio")
        s.unpairConfirmed(a)
        XCTAssertEqual(ra.unpairs, 1)
        ra.say("unpaired")
        XCTAssertTrue(ra.forgotten)
        XCTAssertEqual(s.list.remotes.map(\.id), [b])
        XCTAssertFalse(menuTitles(s).contains { $0.hasPrefix("studio") })
    }

    /// "Pair again": a new pairing under the computer's name; once paired
    /// it takes the old entry's place, and the old one's files go. Left
    /// before it finished, the old entry stays unpaired.
    func testPairAgainReplacesTheEntry() throws {
        let s = servers()
        s.show(.remote(a))
        let ra = try XCTUnwrap(made[a])
        ra.say("live", host: "studio")
        ra.say("revoked")

        s.pairAgain(a)
        let p = try XCTUnwrap(s.pairing)
        XCTAssertEqual(s.replacing, a)
        XCTAssertEqual(s.shown, .remote(p))
        XCTAssertEqual(s.name(.remote(p)), "studio")
        XCTAssertEqual(s.window.server, "studio")
        // Left for another server: the pairing goes, the entry stays.
        s.choose(.remote(b))
        XCTAssertEqual(made[p]?.forgotten, true)
        XCTAssertNil(s.replacing)
        XCTAssertEqual(s.list.remotes.map(\.id), [a, b])
        XCTAssertFalse(ra.forgotten)

        s.pairAgain(a)
        let q = try XCTUnwrap(s.pairing)
        made[q]?.say("live", host: "studio")
        XCTAssertNil(s.pairing)
        XCTAssertNil(s.replacing)
        XCTAssertTrue(ra.forgotten)
        XCTAssertEqual(s.list.remotes, [RemoteInfo(id: q, name: "studio"), RemoteInfo(id: b, name: "attic")])
        XCTAssertEqual(s.list.chosen, q)
        XCTAssertEqual(menuTitles(s).filter { $0.hasPrefix("studio") }, ["studio"])
        // A plain pairing is still named "Pairing…" until it is paired.
        s.pairNew()
        XCTAssertEqual(s.name(.remote(try XCTUnwrap(s.pairing))), "Pairing…")
    }

    /// The window shows the unpaired screen; it is rendered off screen (no
    /// UI automation needed) into the shots folder when there is one.
    func testTheUnpairedScreenIsDrawn() throws {
        let s = servers()
        s.show(.remote(a))
        let ra = try XCTUnwrap(made[a])
        ra.say("live", host: "studio")
        ra.say("revoked")
        XCTAssertEqual(ra.screen, .unpaired("studio"))
        guard let dir = ProcessInfo.processInfo.environment["RLORD_SHOTS"], !dir.isEmpty else { return }
        let none = ScreenActions(retry: {}, choose: {}, installPlugin: {}, pair: {}, pairAgain: {}, remove: {})
        let r = ImageRenderer(
            content: ScreenView(screen: ra.screen, actions: none)
                .frame(width: 900, height: 560)
                .background(Color(nsColor: .windowBackgroundColor)))
        r.scale = 2
        let image = try XCTUnwrap(r.cgImage)
        let png = try XCTUnwrap(NSBitmapImageRep(cgImage: image).representation(using: .png, properties: [:]))
        try png.write(to: URL(fileURLWithPath: dir).appendingPathComponent("mac-app-unpaired-screen.png"))
    }

    /// "Remove": it goes as the user's Unpair does, with no engine to ask.
    func testRemoveWipesIt() throws {
        let s = servers()
        s.show(.remote(a))
        let ra = try XCTUnwrap(made[a])
        ra.say("live", host: "studio")
        // Only an unpaired one is removed this way.
        s.remove(a)
        XCTAssertFalse(ra.forgotten)
        ra.say("revoked")
        s.remove(a)
        XCTAssertTrue(ra.forgotten)
        XCTAssertEqual(ra.unpairs, 0)
        XCTAssertEqual(s.list.remotes.map(\.id), [b])
        XCTAssertEqual(s.shown, .remote(b))
        let saved = ServerList.load(dir.appendingPathComponent("servers.json"))
        XCTAssertEqual(saved.remotes.map(\.id), [b])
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

    /// A `servers.json` that can't be decoded loses no pairing: it is kept
    /// aside as `servers.json.bad`, and no remote's folder or keys are
    /// removed, at this launch or the next, while it is there. A good
    /// list prunes an orphan folder and sweeps keys.
    func testABadServerListRemovesNothing() throws {
        let fm = FileManager.default
        try fm.createDirectory(at: dir, withIntermediateDirectories: true)
        let listFile = dir.appendingPathComponent("servers.json")
        let paired = dir.appendingPathComponent("remotes/\(a)", isDirectory: true)
        try fm.createDirectory(at: paired, withIntermediateDirectories: true)
        try Data("{ not json".utf8).write(to: listFile)
        var sweeps = 0
        func make() -> Servers {
            Servers(window: MainWindow(), data: dir, makeRemote: { id, folder in FakeRemote(id: id, dir: folder) }) {
                sweeps += 1
            }
        }
        if case .bad = ServerList.read(listFile) {} else { XCTFail("a bad file reads as bad") }
        XCTAssertEqual(ServerList.read(dir.appendingPathComponent("none.json")), .missing)

        let s = make()
        XCTAssertFalse(s.mayPrune)
        XCTAssertEqual(s.list, ServerList())
        s.prune()
        XCTAssertEqual(sweeps, 0)
        XCTAssertTrue(fm.fileExists(atPath: paired.path))
        XCTAssertFalse(fm.fileExists(atPath: listFile.path))
        XCTAssertEqual(try Data(contentsOf: dir.appendingPathComponent("servers.json.bad")), Data("{ not json".utf8))

        // The next launch, with a fresh list written meanwhile: still nothing.
        ServerList().save(listFile)
        let again = make()
        again.prune()
        XCTAssertEqual(sweeps, 0)
        XCTAssertTrue(fm.fileExists(atPath: paired.path))

        // A second bad file doesn't overwrite the first.
        try Data("also bad".utf8).write(to: listFile)
        _ = make()
        XCTAssertEqual(try Data(contentsOf: dir.appendingPathComponent("servers.json.bad.1")), Data("also bad".utf8))

        // Once the bad files are dealt with, a good list prunes.
        for n in ["servers.json.bad", "servers.json.bad.1"] { try fm.removeItem(at: dir.appendingPathComponent(n)) }
        ServerList().save(listFile)
        let good = make()
        XCTAssertTrue(good.mayPrune)
        good.prune()
        XCTAssertEqual(sweeps, 1)
        XCTAssertFalse(fm.fileExists(atPath: paired.path))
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
