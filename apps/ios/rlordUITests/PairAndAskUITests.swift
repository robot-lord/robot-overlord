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
