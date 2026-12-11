// Remote mode end to end as a user drives it, against the loopback host
// `cargo xtask app test-mac` starts beside the demo (it confirms pairings
// by itself): Server, Pair with Another Computer, a pasted code, this
// Mac's name offered, the host's list, switching servers, the host
// revoking this Mac (kept, unpaired, with "Pair again"), and unpairing
// after the confirm. The app's files go to a fresh folder per test
// (`RLORD_MAC_DATA`). Screenshots of the real window go to
// `target/web-e2e/mac-shots` (`RLORD_SHOTS`).

import XCTest

final class RemoteModeUITests: XCTestCase {
    var appEnv: [String: String] = [:]
    var stack = ""
    var data: URL!
    var app: XCUIApplication!

    override func setUpWithError() throws {
        continueAfterFailure = false
        let e = ProcessInfo.processInfo.environment
        guard let raw = e["RLORD_APP_ENV"],
              let env = try JSONSerialization.jsonObject(with: Data(raw.utf8)) as? [String: String],
              let s = e["RLORD_STACK_CONTROL"], !s.isEmpty
        else { throw XCTSkip("no demo or host (run through cargo xtask app test-mac)") }
        appEnv = env
        stack = s
        data = FileManager.default.temporaryDirectory.appendingPathComponent("rlord-ui-\(UUID().uuidString)")
    }

    override func tearDown() {
        app?.terminate()
        if let data { try? FileManager.default.removeItem(at: data) }
    }

    func launch() {
        app = XCUIApplication()
        var env = appEnv
        env["RLORD_MAC_DATA"] = data.path
        app.launchEnvironment = env
        app.launch()
    }

    /// One host command; the event it said.
    func host(_ cmd: String) throws -> [String: Any] {
        let dir = URL(fileURLWithPath: stack)
        let name = "ui-\(UUID().uuidString.prefix(8))"
        let done = dir.appendingPathComponent("\(name).done")
        try Data(cmd.utf8).write(to: dir.appendingPathComponent("\(name).cmd"))
        let end = Date().addingTimeInterval(60)
        while Date() < end {
            if let d = try? Data(contentsOf: done) {
                return (try? JSONSerialization.jsonObject(with: d) as? [String: Any]) ?? [:]
            }
            Thread.sleep(forTimeInterval: 0.1)
        }
        XCTFail("the host never answered \(cmd)")
        return [:]
    }

    func shot(_ name: String) {
        guard let dir = ProcessInfo.processInfo.environment["RLORD_SHOTS"], !dir.isEmpty else { return }
        let png = app.windows.firstMatch.screenshot().pngRepresentation
        try? png.write(to: URL(fileURLWithPath: dir).appendingPathComponent("\(name).png"))
    }

    var web: XCUIElement { app.webViews.firstMatch }

    /// The Server menu, opened, and one of its items clicked.
    func server(_ item: String) {
        app.menuBars.menuBarItems["Server"].click()
        let i = app.menuBars.menuItems[item]
        XCTAssertTrue(i.waitForExistence(timeout: 5), "no \(item) in the Server menu")
        i.click()
    }

    /// The Server menu's items, read and closed.
    func serverItems() -> [String] {
        app.menuBars.menuBarItems["Server"].click()
        let menu = app.menuBars.menuBarItems["Server"].menus.firstMatch
        _ = menu.waitForExistence(timeout: 5)
        let titles = menu.menuItems.allElementsBoundByIndex.map(\.title).filter { !$0.isEmpty }
        app.typeKey(.escape, modifierFlags: [])
        return titles
    }

    func wait(_ e: XCUIElement, _ what: String, _ timeout: TimeInterval = 30) {
        XCTAssertTrue(e.waitForExistence(timeout: timeout), what)
    }

    /// Pairing by paste on the page: the code, Pair, the name offered,
    /// Continue, then the host's list.
    func pairByPaste(_ name: String) throws {
        let code = web.textFields.firstMatch
        wait(code, "the pairing code field")
        let qr = try XCTUnwrap(try host("pair")["qr"] as? String)
        code.click()
        code.typeText(qr)
        web.buttons["Pair"].click()
        let field = web.textFields.firstMatch
        let offered = NSPredicate(format: "value == %@", name)
        XCTAssertEqual(
            XCTWaiter.wait(for: [expectation(for: offered, evaluatedWith: field)], timeout: 30), .completed,
            "the name offered isn't this Mac's (\(name))")
        web.buttons["Continue"].click()
        wait(web.staticTexts["fixture session 0"].firstMatch, "the host's list", 60)
    }

    func testPairByPasteSwitchAndUnpair() throws {
        launch()
        // This Mac first: its own list.
        wait(web.staticTexts["flaky-login-test"].firstMatch, "this Mac's list")

        server("Pair with Another Computer…")
        let code = web.textFields.firstMatch
        wait(code, "the pairing code field")
        shot("mac-app-pair-code")
        let qr = try XCTUnwrap(try host("pair")["qr"] as? String)
        code.click()
        code.typeText(qr)
        web.buttons["Pair"].click()

        // The name offered is this Mac's.
        let name = Host.current().localizedName ?? ""
        let field = web.textFields.firstMatch
        let offered = NSPredicate(format: "value == %@", name)
        XCTAssertEqual(
            XCTWaiter.wait(for: [expectation(for: offered, evaluatedWith: field)], timeout: 30), .completed,
            "the name offered isn't this Mac's (\(name))")
        shot("mac-app-pair-name")
        web.buttons["Continue"].click()

        // Confirmed on the host (by itself): its list, over the relay.
        wait(web.staticTexts["fixture session 0"].firstMatch, "the host's list", 60)
        shot("mac-app-remote")
        let items = serverItems()
        XCTAssertEqual(items.first, "This Mac")
        let remote = try XCTUnwrap(
            items.first { !["This Mac", "Pair with Another Computer…"].contains($0) && !$0.hasPrefix("Unpair") },
            "\(items)")
        XCTAssertTrue(items.contains("Unpair \(remote)…"), "\(items)")

        // Switch to this Mac and back.
        server("This Mac")
        wait(web.staticTexts["flaky-login-test"].firstMatch, "this Mac's list again")
        server(remote)
        wait(web.staticTexts["fixture session 0"].firstMatch, "the host's list again")

        // The host revokes this Mac: kept, marked unpaired, its screen in
        // place of the page.
        let devices = ((try host("status")["status"] as? [String: Any])?["devices"] as? [[String: Any]]) ?? []
        for d in devices where d["name"] as? String == name {
            let id = try XCTUnwrap(d["id"] as? String)
            _ = try host("rpc relay.revoke {\"device\":\"\(id)\"}")
        }
        let gone = app.staticTexts["screen.unpaired"]
        wait(gone, "the unpaired screen", 60)
        XCTAssertEqual(gone.value as? String ?? gone.label, "\(remote) no longer accepts this Mac.")
        shot("mac-app-unpaired")
        let marked = serverItems()
        XCTAssertTrue(marked.contains("\(remote) (unpaired)"), "\(marked)")
        XCTAssertFalse(marked.contains("Unpair \(remote)…"), "\(marked)")

        // Pair again, by a new code: it takes the old one's place.
        app.buttons["screen.pairAgain"].click()
        try pairByPaste(name)
        let again = serverItems()
        XCTAssertTrue(again.contains(remote), "\(again)")
        XCTAssertFalse(again.contains("\(remote) (unpaired)"), "\(again)")

        // Unpair, after the confirm: the menu forgets it, this Mac shows.
        server("Unpair \(remote)…")
        let sheet = app.sheets.firstMatch
        wait(sheet, "the confirm")
        shot("mac-app-unpair")
        sheet.buttons["Unpair"].click()
        wait(web.staticTexts["flaky-login-test"].firstMatch, "this Mac after unpairing", 30)
        XCTAssertFalse(serverItems().contains(remote))
    }
}
