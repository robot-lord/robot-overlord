// Finding rlord, the reload limit, and the main menu's kept keys.

import AppKit
import XCTest

@testable import rlord

final class RlordLocatorTests: XCTestCase {
    func testRlordBinIsUsedAlone() {
        let exists: (String) -> Bool = { _ in true }
        XCTAssertEqual(
            RlordLocator.find(env: ["RLORD_BIN": "/demo/bin/rlord"], chosen: "/mine", home: "/h", isExecutable: exists),
            .path("/demo/bin/rlord"))
        // Missing: nothing else is tried (a test never reaches this Mac's rlord).
        XCTAssertEqual(
            RlordLocator.find(env: ["RLORD_BIN": "/nope"], chosen: nil, home: "/h", isExecutable: { _ in false }),
            .none(tried: ["/nope"]))
        XCTAssertFalse(RlordLocator.mayAskLoginShell(env: ["RLORD_BIN": "/nope"]))
    }

    func testTheUsersChoiceThenTheUsualPlaces() {
        let have: Set<String> = ["/h/.local/bin/rlord", "/mine/rlord"]
        let found = { (chosen: String?) in
            RlordLocator.find(env: [:], chosen: chosen, home: "/h", isExecutable: { have.contains($0) })
        }
        XCTAssertEqual(found("/mine/rlord"), .path("/mine/rlord"))
        XCTAssertEqual(found(nil), .path("/h/.local/bin/rlord"))
        XCTAssertEqual(
            RlordLocator.find(env: [:], chosen: nil, home: "/h", isExecutable: { _ in false }),
            .none(tried: [
                "/opt/homebrew/bin/rlord", "/usr/local/bin/rlord", "/h/.local/bin/rlord", "/h/.cargo/bin/rlord",
            ]))
    }

    func testTheLoginShellIsAskedOnlyWhenAllowed() {
        XCTAssertTrue(RlordLocator.mayAskLoginShell(env: [:]))
        XCTAssertFalse(RlordLocator.mayAskLoginShell(env: ["RLORD_NO_LOGIN_SHELL": "1"]))
    }

    func testRunCapturesOutputAndStatus() async {
        let r = await Rlord.run("/bin/sh", ["-c", "echo out; echo err >&2; exit 3"], timeout: 10)
        XCTAssertEqual(r, RunResult(status: 3, stdout: "out\n", stderr: "err\n"))
        let slow = await Rlord.run("/bin/sh", ["-c", "sleep 5"], timeout: 0.3)
        XCTAssertEqual(slow.status, -1)
        let env = await Rlord.run("/bin/sh", ["-c", "echo $ONLY"], timeout: 10, env: ["ONLY": "this"])
        XCTAssertEqual(env.stdout, "this\n")
        let missing = await Rlord.run("/nope/rlord", [], timeout: 10)
        XCTAssertEqual(missing.status, -1)
    }
}

final class ReloadLimitTests: XCTestCase {
    func testAPageThatKeepsAskingGetsAScreen() {
        var r: [Date] = []
        let t = Date()
        XCTAssertTrue(LocalMode.mayReload(&r, now: t))
        XCTAssertTrue(LocalMode.mayReload(&r, now: t + 1))
        XCTAssertTrue(LocalMode.mayReload(&r, now: t + 2))
        XCTAssertFalse(LocalMode.mayReload(&r, now: t + 3))
        // A minute later it may again.
        XCTAssertTrue(LocalMode.mayReload(&r, now: t + 61))
    }
}

@MainActor
final class MainMenuTests: XCTestCase {
    /// The keys the app keeps from the page: the standard ones, nothing
    /// more (the user's calls 4 and 7). Binding another key in the menu
    /// takes it from the terminal: change this list only on purpose.
    func testTheKeptKeys() {
        XCTAssertEqual(
            MainMenu.keptKeys(MainMenu.make()),
            [
                "cmd+a", "cmd+c", "cmd+h", "cmd+m", "cmd+q", "cmd+v", "cmd+w", "cmd+x", "cmd+z",
                "ctrl+cmd+f", "opt+cmd+h", "shift+cmd+z",
            ].sorted())
    }

    func testTheMenusAreTheStandardOnes() {
        XCTAssertEqual(MainMenu.make().items.map(\.title), ["rlord", "Edit", "Window"])
    }
}
