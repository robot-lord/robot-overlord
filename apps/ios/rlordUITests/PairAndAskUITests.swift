// The app end to end on a simulator, against the loopback host stack
// (`crates/web/examples/remote_stack.rs`) that `cargo xtask app test-ios`
// starts: the real relay, the real plugin, a daemon with fixture
// sessions. The simulator shares the Mac's 127.0.0.1. The stack's pairing
// code and control folder reach this runner as TEST_RUNNER_RLORD_QR and
// TEST_RUNNER_RLORD_CONTROL (xcodebuild strips the prefix).

import XCTest

final class PairAndAskUITests: XCTestCase {
    var app: XCUIApplication!
    var control: URL!

    override func setUpWithError() throws {
        continueAfterFailure = false
        let env = ProcessInfo.processInfo.environment
        guard let qr = env["RLORD_QR"], let dir = env["RLORD_CONTROL"] else {
            throw XCTSkip("run by `cargo xtask app test-ios`, which starts the host stack")
        }
        control = URL(fileURLWithPath: dir, isDirectory: true)
        app = XCUIApplication()
        // A fresh engine, the stack's code as if scanned, no app lock (a
        // simulator has no passcode).
        app.launchArguments = ["-rlordReset", "YES", "-rlordQR", qr, "-appLock", "NO"]
    }

    /// Runs one stack command (`<name>.cmd` in its control folder) and
    /// waits for its `.done`: the event it said.
    @discardableResult
    func stack(_ command: String) throws -> [String: Any] {
        let name = "\(Int(Date().timeIntervalSince1970 * 1000))-\(command)"
        let cmd = control.appendingPathComponent("\(name).cmd")
        try command.write(to: cmd, atomically: true, encoding: .utf8)
        let done = control.appendingPathComponent("\(name).done")
        let end = Date().addingTimeInterval(60)
        while !FileManager.default.fileExists(atPath: done.path) {
            XCTAssertLessThan(Date(), end, "the stack never ran \(command)")
            Thread.sleep(forTimeInterval: 0.2)
        }
        let said = try Data(contentsOf: done)
        return (try? JSONSerialization.jsonObject(with: said) as? [String: Any]) ?? [:]
    }

    func page() -> XCUIElement { app.webViews.firstMatch }

    /// Any element in the page whose label contains `text`.
    func shows(_ text: String) -> XCUIElement {
        page().descendants(matching: .any)
            .matching(NSPredicate(format: "label CONTAINS %@", text)).firstMatch
    }

    func waitFor(_ e: XCUIElement, _ what: String, timeout: TimeInterval = 30) {
        XCTAssertTrue(e.waitForExistence(timeout: timeout), "never saw \(what)")
    }

    func connected() {
        waitFor(shows(": connected"), "the connection line say connected", timeout: 45)
    }

    func testPairSeeTheListAskAndRecover() throws {
        app.launch()

        // Pairing: the code arrives as if scanned; name the phone, continue.
        let next = page().buttons["Continue"]
        waitFor(next, "the pairing name step")
        next.tap()
        // The stack confirms on the host by itself (--auto-confirm).
        connected()
        waitFor(shows("fixture session 0"), "a fixture session in the list")

        // Away and back: a fresh session, the list still there.
        XCUIDevice.shared.press(.home)
        Thread.sleep(forTimeInterval: 2)
        app.activate()
        connected()
        waitFor(shows("fixture session 0"), "the list after coming back")

        // The relay restarts: the app recovers by itself.
        try stack("restart-relay")
        connected()

        // The overlord's terminal: type into its pane with the keyboard.
        let overlord = page().links.matching(NSPredicate(format: "label CONTAINS 'overlord'")).firstMatch
        waitFor(overlord, "the overlord row")
        overlord.tap()
        waitFor(shows("fake overlord"), "the fake overlord's pane drawn", timeout: 45)
        // Voice is the default where the app dictates: switch to Keys,
        // which brings the keyboard up on the terminal.
        useKeys()
        typeIntoTerminal("hi rlord")
        let answer = "Fake overlord here: you said \"hi rlord\""
        waitFor(shows(answer), "the overlord's answer in its pane")

        // The key row's Enter, after typing on the keyboard.
        typeIntoTerminal("again", enter: false)
        let enterKey = page().buttons.matching(NSPredicate(format: "label == '⏎' OR label == 'Enter'")).firstMatch
        waitFor(enterKey, "the key row's Enter")
        enterKey.tap()
        waitFor(shows("Fake overlord here: you said \"again\""), "the key row's Enter")

        // Away and back: the pane is opened again and drawn whole.
        XCUIDevice.shared.press(.home)
        Thread.sleep(forTimeInterval: 2)
        app.activate()
        connected()
        waitFor(shows(answer), "the pane redrawn after coming back", timeout: 45)
    }

    /// Screenshots of the input dock (Voice idle, listening, a draft, the
    /// ⋯ sheet, Keys with the keyboard up and down, a viewer's dock), light
    /// and dark, into the folder `TEST_RUNNER_RLORD_SHOTS` names. Skipped
    /// without it. Dictation is the debug stand-in (`-rlordFakeDictation`).
    func testShowsTheInputDock() throws {
        guard let dir = ProcessInfo.processInfo.environment["RLORD_SHOTS"] else {
            throw XCTSkip("screenshots only when TEST_RUNNER_RLORD_SHOTS names a folder")
        }
        let shots = URL(fileURLWithPath: dir, isDirectory: true)
        try FileManager.default.createDirectory(at: shots, withIntermediateDirectories: true)
        func shot(_ name: String) throws {
            Thread.sleep(forTimeInterval: 0.8)
            try XCUIScreen.main.screenshot().pngRepresentation
                .write(to: shots.appendingPathComponent("\(name).png"))
        }
        // (A toggle, aria-pressed, is a switch to XCUITest: any element by label.)
        let button = { (label: String) in
            self.page().descendants(matching: .any)
                .matching(NSPredicate(format: "label == %@", label)).firstMatch
        }
        let voice = page().buttons.matching(NSPredicate(format: "label BEGINSWITH 'Voice'")).firstMatch
        let fake = ["-rlordFakeDictation", "run the tests and fix what fails, then open a pull request"]
        /// The app (again) in `look`, on the overlord's terminal. The
        /// appearance is the page's own (`-rlordAppearance`).
        func open(_ look: String, first: [String] = [], extra: [String] = []) {
            if app.state == .runningForeground {
                // Away first, as a phone would be: WebKit writes the
                // page's storage out (the mode is kept across restarts).
                XCUIDevice.shared.press(.home)
                Thread.sleep(forTimeInterval: 3)
            }
            app.terminate()
            app.launchArguments = first + ["-appLock", "NO", "-rlordAppearance", look] + fake + extra
            app.launch()
            if !first.isEmpty {
                let next = page().buttons["Continue"]
                waitFor(next, "the pairing name step")
                next.tap()
            }
            connected()
            let overlord = page().links.matching(NSPredicate(format: "label CONTAINS 'overlord'")).firstMatch
            waitFor(overlord, "the overlord row")
            overlord.tap()
            waitFor(shows("fake overlord"), "the fake overlord's pane drawn", timeout: 45)
        }

        // A code of its own: the other test used the stack's first.
        let qr = try XCTUnwrap(try stack("pair")["qr"] as? String)
        for (n, look) in ["light", "dark"].enumerated() {
            open(look, first: n == 0 ? ["-rlordReset", "YES", "-rlordQR", qr] : [])
            // The other test's phone, or this one before, may still hold it.
            let takeOver = page().buttons["Take over"]
            if takeOver.waitForExistence(timeout: 3) { takeOver.tap() }
            if n == 0 {
                if voice.waitForExistence(timeout: 3) { voice.tap() }
            } else {
                // Keys, picked last time, was kept across the restart.
                waitFor(voice, "Keys kept across a restart", timeout: 10)
                voice.tap()
            }
            let mic = button("dictate")
            waitFor(mic, "the microphone")
            try shot("voice-idle-\(look)")
            mic.tap()
            waitFor(shows("fix what fails"), "the words so far", timeout: 10)
            try shot("voice-listening-\(look)")
            page().buttons["Done"].tap()
            waitFor(page().textViews["draft"], "the draft card")
            try shot("voice-draft-\(look)")
            page().buttons["Clear"].tap()
            button("more keys").tap()
            waitFor(page().buttons["Copy screen"], "the ⋯ sheet")
            try shot("voice-more-\(look)")
            button("more keys").tap()
            useKeys()
            XCTAssertTrue(app.keyboards.firstMatch.waitForExistence(timeout: 10), "no keyboard in Keys")
            try shot("keys-\(look)")
            button("hide the keyboard").tap()
            let gone = NSPredicate(format: "exists == false")
            let down = expectation(for: gone, evaluatedWith: app.keyboards.firstMatch)
            wait(for: [down], timeout: 10)
            try shot("keys-hidden-\(look)")
        }
        // Another screen takes the pane: the dock says who, with Take over.
        try stack("hold-overlord")
        waitFor(shows("Controlled by"), "the viewer's dock")
        try shot("viewer-dark")
        open("light")
        waitFor(shows("Controlled by"), "the viewer's dock")
        try shot("viewer-light")
        page().buttons["Take over"].tap()
        waitFor(voice, "the key row back after Take over")
        voice.tap()
        // The speech model still loading (the stand-in's takes 25 s): the
        // line above the dock, then a tap records at once.
        open("dark", extra: ["-rlordFakeModelSeconds", "25"])
        let again = page().buttons["Take over"]
        if again.waitForExistence(timeout: 3) { again.tap() }
        waitFor(shows("Getting voice ready"), "the model's line")
        try shot("voice-warming-dark")
        button("dictate").tap()
        waitFor(shows("preview starts when voice is ready"), "the card waiting for the model")
        try shot("voice-listening-warming-dark")
        button("cancel dictation").tap()
    }

    /// Screenshots of the screens the dock test doesn't show (pairing's
    /// two steps, the list and its Groups tab and filter, the new-session
    /// sheet, the View sheet, a stopped session's Transcript and Details
    /// and a confirm, a long name in the bar, the overlord's Transcript and
    /// Details, the status screen, a toast, the computer offline on the
    /// list and on an inner screen), light and dark, into the folder
    /// `TEST_RUNNER_RLORD_SHOTS` names. Skipped without it. Names as in the
    /// screenshot checklist (docs/working/phone-polish.md).
    func testShowsTheScreens() throws {
        guard let dir = ProcessInfo.processInfo.environment["RLORD_SHOTS"] else {
            throw XCTSkip("screenshots only when TEST_RUNNER_RLORD_SHOTS names a folder")
        }
        let shots = URL(fileURLWithPath: dir, isDirectory: true)
        try FileManager.default.createDirectory(at: shots, withIntermediateDirectories: true)
        func shot(_ name: String) throws {
            Thread.sleep(forTimeInterval: 0.8)
            try XCUIScreen.main.screenshot().pngRepresentation
                .write(to: shots.appendingPathComponent("\(name).png"))
        }
        let labelled = { (label: String) in
            self.page().descendants(matching: .any)
                .matching(NSPredicate(format: "label == %@", label)).firstMatch
        }
        func tap(_ label: String) {
            let e = labelled(label)
            waitFor(e, label)
            e.tap()
        }
        func link(_ text: String) -> XCUIElement {
            page().links.matching(NSPredicate(format: "label CONTAINS %@", text)).firstMatch
        }
        for look in ["light", "dark"] {
            // A code of its own, held on its six digits until confirmed.
            try stack("hold-pairing")
            let qr = try XCTUnwrap(try stack("pair")["qr"] as? String)
            app.terminate()
            app.launchArguments = [
                "-rlordReset", "YES", "-rlordQR", qr, "-appLock", "NO", "-rlordAppearance", look,
            ]
            app.launch()
            let next = page().buttons["Continue"]
            waitFor(next, "the pairing name step")
            try shot("pair-name-\(look)")
            next.tap()
            waitFor(shows("code "), "the six digits")
            try shot("pair-code-\(look)")
            try stack("confirm")
            connected()
            waitFor(shows("fixture session 0"), "a fixture session in the list")
            try shot("list-\(look)")

            tap("Groups")
            try shot("list-groups-\(look)")
            tap("Sessions")

            let filter = labelled("filter sessions")
            waitFor(filter, "the filter")
            filter.tap()
            XCTAssertTrue(app.keyboards.firstMatch.waitForExistence(timeout: 10), "no keyboard")
            app.typeText("release")
            try shot("list-filter-\(look)")
            app.typeText(String(repeating: XCUIKeyboardKey.delete.rawValue, count: 7))

            let viewButton = page().buttons.matching(NSPredicate(format: "label BEGINSWITH 'View:'")).firstMatch
            waitFor(viewButton, "the View button")
            viewButton.tap()
            waitFor(page().buttons["Done"], "the View sheet")
            try shot("list-view-sheet-\(look)")
            page().buttons["Done"].tap()

            tap("New session")
            try shot("new-session-\(look)")
            tap("close")

            let row = link("fixture session 0")
            waitFor(row, "fixture session 0's row")
            row.tap()
            waitFor(shows("This session isn't running"), "the Resume card")
            try shot("session-transcript-\(look)")
            tap("Details")
            try shot("session-details-\(look)")
            tap("Archive")
            waitFor(shows("Archive it"), "the confirm")
            try shot("session-confirm-\(look)")
            tap("No")
            tap("back to the list")

            let long = link("fixture session 5")
            waitFor(long, "fixture session 5's row")
            long.tap()
            waitFor(shows("Transcript"), "fixture session 5")
            try shot("session-long-name-\(look)")
            tap("back to the list")

            let overlord = link("overlord")
            waitFor(overlord, "the overlord")
            overlord.tap()
            tap("Transcript")
            waitFor(shows("What needs me today?"), "the overlord's transcript")
            try shot("overlord-transcript-\(look)")
            tap("Details")
            waitFor(shows("OpenCode"), "the overlord's agents")
            try shot("overlord-details-\(look)")
            tap("back to the list")

            tap("this phone")
            waitFor(shows("App lock"), "the status screen")
            try shot("status-\(look)")
            tap("back to the list")

            let sent = try stack("notice The overlord archived fixture session 7.")
            XCTAssertEqual(sent["sent"] as? Bool, true, "no phone to send the notice to")
            waitFor(shows("archived fixture session 7"), "the toast")
            try shot("toast-\(look)")
            tap("dismiss")

            try stack("stop-plugin")
            waitFor(shows("is offline"), "the computer offline")
            try shot("offline-\(look)")
            row.tap()
            waitFor(shows("is offline"), "the computer offline on an inner screen")
            try shot("offline-inner-\(look)")
            tap("back to the list")
            // (The supervisor settles after a stop before the next start.)
            Thread.sleep(forTimeInterval: 1)
            try stack("start-plugin")
            connected()
        }
    }

    /// Screenshots of the screens round 3 added to the checklist: the
    /// app lock, the Scan step and the scanner, the list empty, with no
    /// match and with an archived row, a session's Edit and the fork form,
    /// the manual form (top and bottom), the repo picker, a parked form's
    /// banner and the overlord's proposal. Light and dark, into the folder
    /// `TEST_RUNNER_RLORD_SHOTS` names. Skipped without it.
    func testShowsMoreScreens() throws {
        guard let dir = ProcessInfo.processInfo.environment["RLORD_SHOTS"] else {
            throw XCTSkip("screenshots only when TEST_RUNNER_RLORD_SHOTS names a folder")
        }
        let shots = URL(fileURLWithPath: dir, isDirectory: true)
        try FileManager.default.createDirectory(at: shots, withIntermediateDirectories: true)
        func shot(_ name: String) throws {
            Thread.sleep(forTimeInterval: 0.8)
            try XCUIScreen.main.screenshot().pngRepresentation
                .write(to: shots.appendingPathComponent("\(name).png"))
        }
        let labelled = { (label: String) in
            self.page().descendants(matching: .any)
                .matching(NSPredicate(format: "label == %@", label)).firstMatch
        }
        func tap(_ label: String) {
            let e = labelled(label)
            waitFor(e, label)
            e.tap()
        }
        func link(_ text: String) -> XCUIElement {
            page().links.matching(NSPredicate(format: "label CONTAINS %@", text)).firstMatch
        }
        func show(_ choice: String) {
            let view = page().buttons.matching(NSPredicate(format: "label BEGINSWITH 'View:'")).firstMatch
            waitFor(view, "the View button")
            view.tap()
            tap(choice)
            page().buttons["Done"].tap()
        }
        // The camera's permission prompt, if a simulator asks.
        addUIInterruptionMonitor(withDescription: "camera") { alert in
            for b in ["Allow", "OK"] {
                let button = alert.buttons.matching(NSPredicate(format: "label == %@", b)).firstMatch
                if button.exists {
                    button.tap()
                    return true
                }
            }
            return false
        }
        func launch(_ args: [String]) {
            app.terminate()
            app.launchArguments = args
            app.launch()
            // A camera prompt left from an earlier run sits over everything.
            let prompt = XCUIApplication(bundleIdentifier: "com.apple.springboard").alerts.firstMatch
            if prompt.waitForExistence(timeout: 2) {
                let allow = prompt.buttons.matching(NSPredicate(format: "label == 'Allow'")).firstMatch
                if allow.exists { allow.tap() }
            }
        }
        for look in ["light", "dark"] {
            let appearance = ["-rlordAppearance", look]
            // The app lock's cover (a simulator has no passcode: as far as it shows).
            launch(["-rlordReset", "YES", "-appLock", "YES"] + appearance)
            XCTAssertTrue(app.buttons["unlock"].waitForExistence(timeout: 10), "no lock cover")
            // The system's passcode sheet comes up over the cover: close it
            // (its × at the top left), so the cover itself shows.
            Thread.sleep(forTimeInterval: 2)
            XCUIApplication(bundleIdentifier: "com.apple.springboard")
                .coordinate(withNormalizedOffset: CGVector(dx: 0.09, dy: 0.115)).tap()
            Thread.sleep(forTimeInterval: 1)
            try shot("lock-\(look)")
            // Pairing's first step, and the scanner.
            launch(["-rlordReset", "YES", "-appLock", "NO"] + appearance)
            let scan = page().buttons["Scan"]
            waitFor(scan, "the Scan step")
            try shot("pair-start-\(look)")
            scan.tap()
            let cancel = app.navigationBars.buttons["Cancel"]
            XCTAssertTrue(cancel.waitForExistence(timeout: 10), "no scanner")
            Thread.sleep(forTimeInterval: 1.5)
            app.tap()
            try shot("scanner-\(look)")
            cancel.tap()

            let qr = try XCTUnwrap(try stack("pair")["qr"] as? String)
            launch(["-rlordReset", "YES", "-rlordQR", qr, "-appLock", "NO"] + appearance)
            let next = page().buttons["Continue"]
            waitFor(next, "the pairing name step")
            next.tap()
            connected()
            waitFor(shows("fixture session 0"), "a fixture session in the list")

            show("Archived")
            waitFor(shows("No sessions yet"), "the empty list")
            try shot("list-empty-\(look)")
            try stack(#"rpc session.archive {"ref":"fixture-7"}"#)
            show("Both")
            waitFor(shows("fixture session 7"), "the archived row")
            // (It is last: scroll the list to it.)
            page().swipeUp()
            try shot("list-archived-\(look)")
            try stack(#"rpc session.unarchive {"ref":"fixture-7"}"#)
            show("Live")

            let filter = labelled("filter sessions")
            waitFor(filter, "the filter")
            filter.tap()
            app.typeText("zzz")
            waitFor(shows("Nothing matches"), "nothing matches")
            try shot("list-nomatch-\(look)")
            tap("Clear filter")

            let row = link("fixture session 0")
            waitFor(row, "fixture session 0's row")
            row.tap()
            tap("Details")
            tap("Edit")
            waitFor(page().buttons["Save"], "the edit form")
            try shot("session-edit-\(look)")
            page().buttons["Cancel"].tap()
            tap("Fork")
            waitFor(shows("What should the fork do first?"), "the fork form")
            try shot("fork-\(look)")
            tap("close")
            tap("back to the list")

            tap("New session")
            tap("Fill in every field yourself instead (no overlord)")
            waitFor(page().buttons["Launch"], "the manual form")
            try shot("new-session-manual-\(look)")
            page().buttons["Launch"].swipeUp()
            try shot("new-session-manual-bottom-\(look)")
            // (Close is scrolled away; the button bar's Cancel isn't.)
            page().buttons["Cancel"].tap()

            tap("New session")
            let pick = page().buttons.matching(NSPredicate(format: "label BEGINSWITH '/'")).firstMatch
            waitFor(pick, "the repo button")
            pick.tap()
            Thread.sleep(forTimeInterval: 1)
            try shot("picker-\(look)")
            // A form of the user's own, then the overlord's: the banner.
            let describe = page().textViews.firstMatch
            describe.tap()
            app.typeText("tidy the release notes")
            // The keyboard's first-time tip, if the simulator shows it.
            let tip = app.staticTexts.matching(NSPredicate(format: "label BEGINSWITH 'Speed up your typing'")).firstMatch
            if tip.waitForExistence(timeout: 2) {
                app.buttons.matching(NSPredicate(format: "label == 'Continue'")).firstMatch.tap()
            }
            try stack(#"rpc ui.confirm_new_session {"description":"Tidy the release notes for 1.4","agent":"codex","tags":["release"],"note":"Codex, as the last release sessions used it.","changed":["agent"]}"#)
            waitFor(shows("The overlord opened"), "the parked form's banner")
            try shot("banner-\(look)")
            // (Open it now keeps the form already open: owed, see the plan.)
            tap("dismiss")
            page().buttons["Cancel"].tap()
            // With no form of the user's open, the proposal opens by itself.
            try stack(#"rpc ui.confirm_new_session {"description":"Tidy the release notes for 1.4","agent":"codex","tags":["release"],"note":"Codex, as the last release sessions used it.","changed":["agent"]}"#)
            waitFor(shows("Codex, as the last release"), "the overlord's proposal")
            try shot("new-session-proposal-\(look)")
            tap("close")
        }
    }

    /// The input dock's switch to Keys, when it shows Voice.
    func useKeys() {
        let keys = page().buttons.matching(NSPredicate(format: "label BEGINSWITH 'Keys'")).firstMatch
        if keys.waitForExistence(timeout: 5) { keys.tap() }
    }

    /// Tap the terminal (its keyboard comes up, unless it is up) and type
    /// `text`. (xterm.js's text area is a few points wide: tap the screen.)
    func typeIntoTerminal(_ text: String, enter: Bool = true) {
        if !app.keyboards.firstMatch.exists {
            page().coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.4)).tap()
        }
        let kb = app.keyboards.firstMatch
        XCTAssertTrue(kb.waitForExistence(timeout: 10), "no keyboard for the terminal")
        app.typeText(enter ? text + "\n" : text)
    }
}
