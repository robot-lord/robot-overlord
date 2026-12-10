// Local mode end to end, against the demo rlord `cargo xtask app
// test-mac` starts (never this Mac's own): the page loads and works as in
// a browser, a rotated token and a stopped plugin each come back by
// themselves, the screens for no rlord and no plugin show their step,
// Cmd-W closes the window without quitting, and the hotkey brings it
// back. The demo is driven through its control folder: `<name>.cmd`
// asks, `<name>.out` answers (`app_mac.rs`).

import XCTest

final class LocalModeUITests: XCTestCase {
    var appEnv: [String: String] = [:]
    var control = ""
    var app: XCUIApplication!

    override func setUpWithError() throws {
        continueAfterFailure = false
        let e = ProcessInfo.processInfo.environment
        guard let raw = e["RLORD_APP_ENV"],
              let env = try JSONSerialization.jsonObject(with: Data(raw.utf8)) as? [String: String],
              let c = e["RLORD_CONTROL"]
        else { throw XCTSkip("no demo rlord (run through cargo xtask app test-mac)") }
        appEnv = env
        control = c
    }

    override func tearDown() {
        app?.terminate()
    }

    /// The app, with the demo's environment (and `RLORD_BIN` changed).
    func launch(rlord: String? = nil) {
        app = XCUIApplication()
        var env = appEnv
        if let rlord { env["RLORD_BIN"] = rlord }
        app.launchEnvironment = env
        app.launch()
    }

    /// Ask the demo for something; its answer.
    @discardableResult
    func ask(_ name: String) throws -> String {
        let dir = URL(fileURLWithPath: control)
        let out = dir.appendingPathComponent("\(name).out")
        try? FileManager.default.removeItem(at: out)
        try Data().write(to: dir.appendingPathComponent("\(name).cmd"))
        let end = Date().addingTimeInterval(30)
        while Date() < end {
            if let s = try? String(contentsOf: out, encoding: .utf8) {
                XCTAssertTrue(s.hasPrefix("ok"), "\(name): \(s)")
                return s
            }
            Thread.sleep(forTimeInterval: 0.1)
        }
        XCTFail("the demo never answered \(name)")
        return ""
    }

    var web: XCUIElement { app.webViews.firstMatch }

    /// The page's connection word (`.conn` in the sidebar).
    func connected(_ timeout: TimeInterval = 30) -> Bool {
        web.staticTexts["connected"].waitForExistence(timeout: timeout)
    }

    func testThePageLoadsAndWorks() throws {
        launch()
        XCTAssertTrue(connected(), "the page never connected")
        let row = web.staticTexts["flaky-login-test"].firstMatch
        XCTAssertTrue(row.waitForExistence(timeout: 10), "the list didn't load")
        row.click()
        // The session's line names it too once its pane is open.
        let heading = web.staticTexts.matching(identifier: "flaky-login-test")
        let open = NSPredicate(format: "count >= 2")
        XCTAssertEqual(
            XCTWaiter.wait(for: [expectation(for: open, evaluatedWith: heading)], timeout: 10), .completed,
            "the pane didn't open")
        // Take it over if the terminal still has it, then type into it.
        let take = web.buttons["Take over"]
        if take.waitForExistence(timeout: 2) { take.click() }
        let term = web.textViews.firstMatch.exists ? web.textViews.firstMatch : web.groups.firstMatch
        term.click()
        let word = "mac-app-\(Int.random(in: 1000...9999))"
        app.typeText(word)
        let end = Date().addingTimeInterval(15)
        var seen = false
        while Date() < end, !seen {
            seen = try ask("screen").contains(word)
            if !seen { Thread.sleep(forTimeInterval: 0.3) }
        }
        XCTAssertTrue(seen, "typing never reached the agent's pane")
    }

    func testARotatedTokenComesBackByItself() throws {
        launch()
        XCTAssertTrue(connected())
        try ask("new-token")
        // The old page is refused; the shell asks rlord again and loads the
        // new link.
        let expired = web.staticTexts["this link has expired: run `rlord web` again"]
        _ = expired.waitForExistence(timeout: 5)
        XCTAssertTrue(connected(30), "the page didn't come back after a new token")
        XCTAssertFalse(expired.exists)
    }

    func testAStoppedPluginComesBackByItself() throws {
        launch()
        XCTAssertTrue(connected())
        try ask("web-stop")
        XCTAssertTrue(
            web.staticTexts["disconnected, retrying…"].waitForExistence(timeout: 10),
            "the page didn't notice the plugin stopped")
        // After a few seconds closed, the page asks the shell, whose
        // `rlord web url` starts the plugin again.
        XCTAssertTrue(connected(45), "the page didn't come back after the plugin stopped")
    }

    func testNoRlordShowsHowToInstallIt() throws {
        launch(rlord: "/nonexistent/rlord")
        XCTAssertTrue(app.staticTexts["Install rlord"].waitForExistence(timeout: 15))
        XCTAssertTrue(app.staticTexts["brew install robot-lord/tap/rlord"].exists)
        XCTAssertTrue(app.buttons["Choose…"].exists)
        XCTAssertTrue(app.buttons["Try again"].exists)
    }

    func testNoPluginOffersToInstallIt() throws {
        let fake = try XCTUnwrap(ProcessInfo.processInfo.environment["RLORD_FAKE_NO_PLUGIN"])
        launch(rlord: fake)
        XCTAssertTrue(app.staticTexts["Install the web plugin"].waitForExistence(timeout: 15))
        XCTAssertTrue(app.buttons["Install the web plugin"].exists)
    }

    /// `[mac] hotkey` (default ctrl+opt+o), typed while another app is in
    /// front, brings the closed window back to the front.
    func testTheHotkeyBringsTheWindowForward() throws {
        launch()
        XCTAssertTrue(connected())
        app.typeKey("w", modifierFlags: .command)
        let gone = NSPredicate(format: "count == 0")
        XCTAssertEqual(
            XCTWaiter.wait(for: [expectation(for: gone, evaluatedWith: app.windows)], timeout: 5), .completed)
        let finder = XCUIApplication(bundleIdentifier: "com.apple.finder")
        finder.activate()
        XCTAssertTrue(finder.wait(for: .runningForeground, timeout: 10))
        finder.typeKey("o", modifierFlags: [.control, .option])
        XCTAssertTrue(app.wait(for: .runningForeground, timeout: 10), "the hotkey didn't bring the app forward")
        let back = NSPredicate(format: "count == 1")
        XCTAssertEqual(
            XCTWaiter.wait(for: [expectation(for: back, evaluatedWith: app.windows)], timeout: 5), .completed,
            "the window didn't come back")
    }

    /// The user's call 4: Cmd-W is the standard close; the app keeps
    /// running (Cmd-Q quits).
    func testCmdWClosesTheWindowAndTheAppStays() throws {
        launch()
        XCTAssertTrue(connected())
        app.typeKey("w", modifierFlags: .command)
        let gone = NSPredicate(format: "count == 0")
        XCTAssertEqual(
            XCTWaiter.wait(for: [expectation(for: gone, evaluatedWith: app.windows)], timeout: 5), .completed)
        XCTAssertEqual(app.state, .runningForeground)
    }
}
