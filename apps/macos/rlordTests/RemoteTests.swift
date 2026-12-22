// Remote mode's pure parts: the shell's share of the engine's bridge, what
// it reads of the engine's `conn`, the servers it keeps, and the keys
// (Secure Enclave keys in the app's keychain access group).

import CryptoKit
import WebKit
import XCTest

@testable import rlord

final class RemoteShellTests: XCTestCase {
    func testTheShellServesItsOwnAndPassesTheRest() {
        XCTAssertEqual(RemoteShell.parse(#"{"app":"pair_code","code":"  RLORD1:abc\n"}"#), .pairCode("RLORD1:abc"))
        XCTAssertEqual(RemoteShell.parse(#"{"app":"pair_code","code":"  "}"#), .drop)
        XCTAssertEqual(RemoteShell.parse(#"{"app":"pair_code"}"#), .drop)
        let long = String(repeating: "x", count: RemoteShell.maxCode + 1)
        XCTAssertEqual(RemoteShell.parse(#"{"app":"pair_code","code":"\#(long)"}"#), .drop)
        XCTAssertEqual(RemoteShell.parse(#"{"app":"settings"}"#), .settings)
        XCTAssertEqual(RemoteShell.parse(#"{"app":"paste"}"#), .paste)
        XCTAssertEqual(RemoteShell.parse(#"{"app":"copy","text":"hi"}"#), .copy("hi"))
        for phoneOnly in ["scan", "haptic", "dictate_start", "dictate_stop", "dictate_cancel", "dictate_warm"] {
            XCTAssertEqual(RemoteShell.parse(#"{"app":"\#(phoneOnly)"}"#), .drop, phoneOnly)
        }
        // The engine's: requests, panes, its own app messages.
        for engine in [
            #"{"id":"1","op":"snapshot"}"#, #"{"pane":"input","stream":1,"b":"aGk="}"#,
            #"{"app":"ready"}"#, #"{"app":"pair_continue","name":"x"}"#, #"{"app":"unpair"}"#,
            "not json",
        ] {
            XCTAssertNil(RemoteShell.parse(engine), engine)
        }
        XCTAssertTrue(RemoteShell.settingsEvent.contains(#""platform":"macos""#))
    }

    func testConnSaysTheComputersNameOncePaired() {
        XCTAssertEqual(ConnInfo.parse(#"{"event":"conn","state":"unpaired"}"#), ConnInfo(state: "unpaired", host: nil))
        let live = ConnInfo.parse(#"{"event":"conn","host":"studio","relay":"x","state":"live"}"#)
        XCTAssertEqual(live, ConnInfo(state: "live", host: "studio"))
        XCTAssertTrue(live!.paired)
        XCTAssertFalse(ConnInfo(state: "unpaired", host: nil).paired)
        XCTAssertNil(ConnInfo.parse(#"{"event":"pane","stream":1,"type":"data","b":"x"}"#))
        XCTAssertNil(ConnInfo.parse(#"{"event":"hello","api":4}"#))
        // `revoked` once the pairing's lifetime ended says `expired`.
        XCTAssertEqual(
            ConnInfo.parse(#"{"event":"conn","state":"revoked","host":"studio","expired":true}"#),
            ConnInfo(state: "revoked", host: "studio", expired: true))
        XCTAssertEqual(ConnInfo.parse(#"{"event":"conn","state":"revoked"}"#)?.expired, false)
    }

    func testTheRemotePageIsLockedToTheBundle() async throws {
        let list = try await WKContentRuleListStore.default().compileContentRuleList(
            forIdentifier: "rlord-remote-page-test", encodedContentRuleList: remotePageRules)
        XCTAssertNotNil(list)
        // No URL but the page's own scheme in the rules.
        for scheme in ["http", "ws", "wss", "file"] {
            XCTAssertFalse(remotePageRules.contains("\(scheme)://"), scheme)
        }
    }
}

final class ServerListTests: XCTestCase {
    func testItKeepsWhatItShouldAndNamesServers() throws {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: dir) }
        let url = dir.appendingPathComponent("servers.json")
        XCTAssertEqual(ServerList.load(url), ServerList())
        let id = UUID().uuidString
        var l = ServerList(chosen: id, remotes: [RemoteInfo(id: id, name: "studio")])
        l.save(url)
        XCTAssertEqual(ServerList.load(url), l)
        XCTAssertEqual(l.name(.local), "This Mac")
        XCTAssertEqual(l.name(.remote(id)), "studio")
        // An id the app didn't make, and a chosen one no longer listed.
        l.remotes.append(RemoteInfo(id: "../escape", name: "x"))
        l.chosen = UUID().uuidString
        l.save(url)
        let back = ServerList.load(url)
        XCTAssertEqual(back.remotes.map(\.id), [id])
        XCTAssertEqual(back.chosen, "local")
        XCTAssertEqual(Target(key: "local"), .local)
        XCTAssertEqual(Target(key: id), .remote(id))
        XCTAssertEqual(Target.remote(id).key, id)
    }

    /// Choosing a server takes no key from the page.
    @MainActor
    func testTheServerMenuHasNoKeys() throws {
        let menu = MainMenu.make()
        let server = try XCTUnwrap(menu.items.first { $0.title == "Server" }?.submenu)
        XCTAssertEqual(MainMenu.keptKeys(server), [])
        // As the app fills it: this Mac, the paired computers, pairing.
        let filled = NSMenu(title: "Server")
        Servers(window: MainWindow()).menuNeedsUpdate(filled)
        XCTAssertEqual(filled.items.first?.title, "This Mac")
        XCTAssertTrue(filled.items.contains { $0.title == "Pair with Another Computer…" })
        XCTAssertEqual(MainMenu.keptKeys(filled), [])
    }

    func testThisMacHasAName() {
        XCTAssertFalse(thisMacName().isEmpty)
        XCTAssertNotEqual(thisMacName(), "rlord-device bridge")
    }
}

final class MacKeysTests: XCTestCase {
    var dir: URL!

    override func setUpWithError() throws {
        // The keychain group comes with the app's signature (the team's
        // profile): without it there is nothing to test.
        XCTAssertNotNil(MacKeys.group, MacKeys.unsigned)
        try XCTSkipIf(MacKeys.group == nil)
        dir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
    }

    override func tearDown() {
        if let dir {
            MacKeys.wipe(scope: dir.path)
            try? FileManager.default.removeItem(at: dir)
        }
    }

    func testTheGroupIsTheAppsOwn() throws {
        let group = try XCTUnwrap(MacKeys.group)
        let id = try XCTUnwrap(Bundle.main.bundleIdentifier)
        XCTAssertTrue(group.hasSuffix("." + id), group)
    }

    func check(hardware: Bool) throws {
        let scope = dir.path
        let s = MacSigners(scope: scope, hardware: hardware)
        XCTAssertEqual(s.hardware(), hardware)
        let pub = try s.create(label: "relay-01")
        XCTAssertEqual(pub.count, 65)
        XCTAssertEqual(try s.publicKey(label: "relay-01"), pub)
        // A fresh object finds the same key: it lives in the keychain.
        XCTAssertEqual(try MacSigners(scope: scope, hardware: hardware).publicKey(label: "relay-01"), pub)
        let msg = Data("transcript".utf8)
        let der = try s.sign(label: "relay-01", msg: msg)
        let key = try P256.Signing.PublicKey(x963Representation: pub)
        XCTAssertTrue(key.isValidSignature(try P256.Signing.ECDSASignature(derRepresentation: der), for: msg))
        // No key file in the remote's folder.
        XCTAssertEqual(try FileManager.default.contentsOfDirectory(atPath: scope), [])
        // Another remote has no such key.
        XCTAssertThrowsError(try MacSigners(scope: scope + "-other", hardware: hardware).publicKey(label: "relay-01"))
        s.delete(label: "relay-01")
        XCTAssertThrowsError(try s.publicKey(label: "relay-01"))

        let v = MacVault(scope: scope, hardware: hardware)
        let sealed = try v.seal(plain: Data("record".utf8))
        XCTAssertFalse(sealed.range(of: Data("record".utf8)) != nil)
        XCTAssertEqual(try MacVault(scope: scope, hardware: hardware).unseal(sealed: sealed), Data("record".utf8))
        XCTAssertNotEqual(try v.seal(plain: Data("record".utf8)), sealed)
        var bad = sealed
        bad[bad.count - 1] ^= 1
        XCTAssertThrowsError(try v.unseal(sealed: bad))
        // Another remote's vault can't open it.
        let otherScope = scope + "-other"
        defer { MacKeys.wipe(scope: otherScope) }
        XCTAssertThrowsError(try MacVault(scope: otherScope, hardware: hardware).unseal(sealed: sealed))

        // Forgetting the remote removes its keys.
        _ = try s.create(label: "relay-02")
        XCTAssertTrue(MacKeys.scopes().contains(scope))
        MacKeys.wipe(scope: scope)
        XCTAssertFalse(MacKeys.scopes().contains(scope))
        XCTAssertThrowsError(try s.publicKey(label: "relay-02"))
    }

    func testEnclaveKeys() throws {
        try XCTSkipUnless(MacKeys.hardware, "no Secure Enclave")
        try check(hardware: true)
    }

    func testSoftwareKeysWithoutAnEnclave() throws {
        try check(hardware: false)
    }

    func testTheSweepRemovesKeysWhoseFolderIsGone() throws {
        let gone = dir.appendingPathComponent("gone").path
        defer { MacKeys.wipe(scope: gone) }
        _ = try MacSigners(scope: gone, hardware: false).create(label: "relay-01")
        _ = try MacSigners(scope: dir.path, hardware: false).create(label: "relay-01")
        MacKeys.sweep()
        XCTAssertFalse(MacKeys.scopes().contains(gone))
        XCTAssertTrue(MacKeys.scopes().contains(dir.path))
    }
}
