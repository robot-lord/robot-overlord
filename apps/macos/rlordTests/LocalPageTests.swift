// Local mode's boundary, as plain values: the one URL form the shell
// accepts, the navigation policy, the frame origin check, the content
// rules, and the page's messages (docs/working/mac-app.md, section 2: what
// check-deps can't see is held here).

import XCTest

@testable import rlord

final class LocalURLTests: XCTestCase {
    let token = String(repeating: "0123456789abcdef", count: 4)

    func testAcceptsOnlyLoopbackWithAToken() throws {
        let u = try XCTUnwrap(LocalURL.parse("http://127.0.0.1:7400/#t=\(token)"))
        XCTAssertEqual(u.port, 7400)
        XCTAssertEqual(u.host, .v4)
        XCTAssertEqual(u.origin, "http://127.0.0.1:7400")
        XCTAssertEqual(u.page.absoluteString, "http://127.0.0.1:7400/#t=\(token)")
        let v6 = try XCTUnwrap(LocalURL.parse("http://[::1]:7400/#t=\(token)"))
        XCTAssertEqual(v6.host, .v6)

        for bad in [
            "http://localhost:7400/#t=\(token)",
            "https://127.0.0.1:7400/#t=\(token)",
            "ws://127.0.0.1:7400/#t=\(token)",
            "http://127.0.0.1.example.com:7400/#t=\(token)",
            "http://127.0.0.2:7400/#t=\(token)",
            "http://0.0.0.0:7400/#t=\(token)",
            "http://user@127.0.0.1:7400/#t=\(token)",
            "http://127.0.0.1/#t=\(token)",
            "http://127.0.0.1:0/#t=\(token)",
            "http://127.0.0.1:07400/#t=\(token)",
            "http://127.0.0.1:70000/#t=\(token)",
            "http://127.0.0.1:7400/x#t=\(token)",
            "http://127.0.0.1:7400/?q=1#t=\(token)",
            "http://127.0.0.1:7400/#t=\(token.prefix(63))",
            "http://127.0.0.1:7400/#t=\(token)0",
            "http://127.0.0.1:7400/#t=\(token.uppercased())",
            "http://127.0.0.1:7400/#t=\(token)&x",
            "http://127.0.0.1:7400/",
            "rlord-app://page/#t=\(token)",
            " http://127.0.0.1:7400/#t=\(token)",
        ] {
            XCTAssertNil(LocalURL.parse(bad), bad)
        }
    }

    func testNavigatesOnlyToItsOwnPage() throws {
        let u = try XCTUnwrap(LocalURL.parse("http://127.0.0.1:7400/#t=\(token)"))
        XCTAssertTrue(u.allows(URL(string: "http://127.0.0.1:7400/")))
        XCTAssertTrue(u.allows(URL(string: "http://127.0.0.1:7400/#/s/flaky")))
        XCTAssertTrue(u.allows(u.page))
        for bad in [
            "http://localhost:7400/",
            "http://127.0.0.1:7401/",
            "https://127.0.0.1:7400/",
            "http://127.0.0.1:7400/assets/x.js",
            "http://127.0.0.1:7400/?q=1",
            "http://127.0.0.1:74000/",
            "https://relay.example.com/",
            "rlord-app://page/",
            "about:blank",
        ] {
            XCTAssertFalse(u.allows(URL(string: bad)), bad)
        }
        XCTAssertFalse(u.allows(nil))
    }

    func testOnlyItsOwnOriginMayTalkToTheShell() throws {
        let u = try XCTUnwrap(LocalURL.parse("http://127.0.0.1:7400/#t=\(token)"))
        XCTAssertTrue(u.isOrigin(protocol: "http", host: "127.0.0.1", port: 7400))
        XCTAssertFalse(u.isOrigin(protocol: "http", host: "127.0.0.1", port: 7401))
        XCTAssertFalse(u.isOrigin(protocol: "https", host: "127.0.0.1", port: 7400))
        XCTAssertFalse(u.isOrigin(protocol: "http", host: "localhost", port: 7400))
        XCTAssertFalse(u.isOrigin(protocol: "rlord-app", host: "page", port: 0))
    }

    func testContentRulesLetOnlyThisOriginThrough() throws {
        let u = try XCTUnwrap(LocalURL.parse("http://127.0.0.1:7400/#t=\(token)"))
        let rules = try XCTUnwrap(
            JSONSerialization.jsonObject(with: Data(u.contentRules.utf8)) as? [[String: Any]])
        XCTAssertEqual(rules.count, 4)
        func filter(_ i: Int) -> String? {
            (rules[i]["trigger"] as? [String: Any])?["url-filter"] as? String
        }
        func action(_ i: Int) -> String? { (rules[i]["action"] as? [String: Any])?["type"] as? String }
        XCTAssertEqual(filter(0), ".*")
        XCTAssertEqual(action(0), "block")
        XCTAssertEqual(filter(1), #"^http://127\.0\.0\.1:7400/"#)
        XCTAssertEqual(filter(2), #"^ws://127\.0\.0\.1:7400/"#)
        XCTAssertEqual(action(1), "ignore-previous-rules")
        XCTAssertEqual(action(2), "ignore-previous-rules")
        // Popups (`window.open`) reach the UI delegate, which makes no
        // window and hands web links to the browser.
        XCTAssertEqual(filter(3), ".*")
        XCTAssertEqual((rules[3]["trigger"] as? [String: Any])?["resource-type"] as? [String], ["popup"])
        XCTAssertEqual(action(3), "ignore-previous-rules")
        // The same rules as regular expressions: what they let through.
        let pass = try [1, 2].map { try NSRegularExpression(pattern: XCTUnwrap(filter($0))) }
        func allowed(_ s: String) -> Bool {
            pass.contains { $0.firstMatch(in: s, range: NSRange(s.startIndex..., in: s)) != nil }
        }
        XCTAssertTrue(allowed("http://127.0.0.1:7400/assets/a.js"))
        XCTAssertTrue(allowed("ws://127.0.0.1:7400/ws"))
        XCTAssertFalse(allowed("http://127.0.0.1:74001/"))
        XCTAssertFalse(allowed("http://127.0.0.1:7401/"))
        XCTAssertFalse(allowed("http://127a0b0c1:7400/"))
        XCTAssertFalse(allowed("http://localhost:7400/"))
        XCTAssertFalse(allowed("https://127.0.0.1:7400/"))
        XCTAssertFalse(allowed("wss://127.0.0.1:7400/"))
        let v6 = try XCTUnwrap(LocalURL.parse("http://[::1]:7400/#t=\(token)"))
        XCTAssertTrue(v6.contentRules.contains(#"^http://\\[::1\\]:7400/"#))
    }
}

final class WebURLAnswerTests: XCTestCase {
    let token = String(repeating: "ab", count: 32)

    func testAPage() {
        let out = #"{"url":"http://127.0.0.1:7400/#t=\#(token)","port":7400,"version":"1.27.0"}"# + "\n"
        XCTAssertEqual(
            WebURLAnswer.parse(status: 0, stdout: out, stderr: ""),
            .page(LocalURL(host: .v4, port: 7400, token: token), version: "1.27.0", hotkey: nil))
    }

    /// `[mac] hotkey` rides along: a string (even "", which is off), or
    /// nothing said.
    func testThePageCarriesTheHotkey() {
        let base = #"{"url":"http://127.0.0.1:7400/#t=\#(token)","port":7400,"version":"1"#
        for (extra, want) in [
            (#","hotkey":"ctrl+opt+o"}"#, "ctrl+opt+o" as String?), (#","hotkey":""}"#, ""),
            (#","hotkey":null}"#, nil), (#","hotkey":3}"#, nil),
        ] {
            guard case .page(_, _, let hotkey) = WebURLAnswer.parse(status: 0, stdout: base + "\"" + extra, stderr: "")
            else { return XCTFail(extra) }
            XCTAssertEqual(hotkey, want, extra)
        }
    }

    func testAnAddressItWontLoad() {
        for url in [
            "http://localhost:7400/#t=\(token)", "http://192.168.1.2:7400/#t=\(token)",
            "https://127.0.0.1:7400/#t=\(token)",
        ] {
            let out = #"{"url":"\#(url)","port":7400,"version":"x"}"#
            guard case .failed(let why) = WebURLAnswer.parse(status: 0, stdout: out, stderr: "") else {
                return XCTFail(url)
            }
            // The message never repeats the URL (it carries the token).
            XCTAssertFalse(why.contains(token))
        }
        // A port that disagrees with the URL.
        let out = #"{"url":"http://127.0.0.1:7400/#t=\#(token)","port":7401,"version":"x"}"#
        XCTAssertNotEqual(WebURLAnswer.parse(status: 0, stdout: out, stderr: "").isPage, true)
    }

    func testThePluginIsntInstalled() {
        let out = #"{"error":"the web plugin is not installed","installed":false}"#
        XCTAssertEqual(
            WebURLAnswer.parse(status: 1, stdout: out, stderr: ""),
            .notInstalled("the web plugin is not installed"))
    }

    func testOtherFailures() {
        let out = #"{"error":"the plugin didn't start: port taken","installed":true}"#
        XCTAssertEqual(
            WebURLAnswer.parse(status: 1, stdout: out, stderr: ""),
            .failed("the plugin didn't start: port taken"))
        let noDaemon = #"{"error":"no daemon","installed":null}"#
        XCTAssertEqual(WebURLAnswer.parse(status: 1, stdout: noDaemon, stderr: ""), .failed("no daemon"))
        // An rlord from before `--json`.
        let old = WebURLAnswer.parse(
            status: 2, stdout: "", stderr: "error: unexpected argument '--json' found\n")
        XCTAssertEqual(old, .failed("This rlord is older than the app: update rlord (`rlord update`)."))
        XCTAssertEqual(WebURLAnswer.parse(status: 1, stdout: "", stderr: "boom\n"), .failed("boom"))
    }
}

extension WebURLAnswer {
    var isPage: Bool {
        if case .page = self { return true }
        return false
    }
}

final class ShellMessageTests: XCTestCase {
    func testTheShellsMessages() {
        XCTAssertEqual(ShellMessage.parse(#"{"type":"reauth","why":"unauthorized"}"#), .reauth)
        XCTAssertEqual(ShellMessage.parse(#"{"type":"reauth"}"#), .reauth)
        XCTAssertEqual(ShellMessage.parse(#"{"type":"settings"}"#), .settings)
        XCTAssertEqual(ShellMessage.parse(#"{"type":"notify.ask"}"#), .askNotify)
        XCTAssertEqual(ShellMessage.parse(#"{"type":"badge","count":3}"#), .badge(3))
        XCTAssertEqual(ShellMessage.parse(#"{"type":"badge","count":0}"#), .badge(0))
        XCTAssertEqual(ShellMessage.parse(#"{"type":"badge","count":123456789}"#), .badge(99_999))
        XCTAssertEqual(ShellMessage.parse(#"{"type":"copy","text":"hi\nthere"}"#), .copy("hi\nthere"))
        XCTAssertEqual(
            ShellMessage.parse(
                ##"{"type":"notify","id":"s1","title":"api needs you","body":"api has a question","route":"#/s/s1"}"##),
            .notify(PageNotice(id: "s1", title: "api needs you", body: "api has a question", route: "#/s/s1")))
    }

    func testBadOnesAreDropped() {
        let long = String(repeating: "x", count: ShellMessage.maxCopy + 1)
        for m in [
            #"{"type":"badge","count":-1}"#, #"{"type":"badge","count":"3"}"#, #"{"type":"badge"}"#,
            #"{"type":"copy"}"#, #"{"type":"copy","text":1}"#, #"{"type":"copy","text":"\#(long)"}"#,
            #"{"type":"notify","id":"s1","title":"t","body":"b"}"#,
            ##"{"type":"notify","id":"","title":"t","body":"b","route":"#/s/s1"}"##,
            #"{"type":"notify","id":"s1","title":"t","body":"b","route":"https://example.com/"}"#,
            ##"{"type":"notify","id":"s1","title":"t","body":"b","route":"#/s/a\nb"}"##,
        ] {
            XCTAssertNil(ShellMessage.parse(m), String(m.prefix(80)))
        }
        // Long words are clipped, not refused.
        let t = String(repeating: "t", count: 500)
        guard case .notify(let n) = ShellMessage.parse(
            ##"{"type":"notify","id":"s1","title":"\##(t)","body":"b","route":"#/overlord"}"##)
        else { return XCTFail("a long title is clipped") }
        XCTAssertEqual(n.title.count, ShellMessage.maxTitle)
        XCTAssertEqual(n.identifier(server: Target.local.key), "rlord-s1")
        XCTAssertEqual(n.identifier(server: "R1"), "rlord-R1-s1")
    }

    /// The engine's messages (the phone page's bridge) mean nothing here:
    /// local mode has no engine.
    func testEngineMessagesAreRefused() {
        for m in [
            #"{"type":"hello"}"#, #"{"type":"request","id":1,"op":"snapshot"}"#,
            #"{"type":"scanned","text":"RLORD1:x"}"#, #"{"type":"pair"}"#, #"{"type":"unpair"}"#,
            #"{"type":"pane.open","session":"x"}"#, #"{"type":"paste"}"#, #"{"type":"haptic"}"#,
            "not json", "[]", #"{"type":1}"#, "",
        ] {
            XCTAssertNil(ShellMessage.parse(m), m)
        }
    }
}

final class NativeTests: XCTestCase {
    func testTheDocksLabel() {
        XCTAssertNil(badgeLabel(0))
        XCTAssertEqual(badgeLabel(1), "1")
        // The Dock counts every server's.
        XCTAssertEqual(badgeSum([:]), 0)
        XCTAssertEqual(badgeSum(["local": 2, "R1": 3, "R2": 0]), 5)
        XCTAssertEqual(badgeLabel(42), "42")
    }

    func testPermissionAsABrowserNamesIt() {
        XCTAssertEqual(NotifyState(.authorized), .granted)
        XCTAssertEqual(NotifyState(.provisional), .granted)
        XCTAssertEqual(NotifyState(.denied), .denied)
        XCTAssertEqual(NotifyState(.notDetermined), .notAsked)
        XCTAssertEqual(settingsAnswer(.notAsked)["notify"] as? String, "default")
        XCTAssertEqual(settingsAnswer(.granted)["keys"] as? String, "all")
        XCTAssertEqual(settingsAnswer(.granted)["platform"] as? String, "macos")
        XCTAssertEqual(settingsAnswer(.granted)["bridge"] as? Int, bridgeVersion)
    }

    func testOnlyAPageRouteGoesBack() {
        for good in ["#/", "#/overlord", "#/s/abc", "#/s/a%20b"] {
            XCTAssertTrue(PageNotice.isRoute(good), good)
        }
        for bad in ["", "/s/a", "https://example.com/#/s/a", "#/s/a\nb", "javascript:1", String(repeating: "#/", count: 200)] {
            XCTAssertFalse(PageNotice.isRoute(bad), bad)
        }
    }
}

final class LinkTests: XCTestCase {
    /// The page's `isWebLink` rule: http and https, any case, nothing else.
    func testOnlyWebLinksOpen() {
        for good in ["https://example.com/", "http://example.com/x?y#z", "HTTPS://Example.com/"] {
            XCTAssertTrue(Links.isWebLink(URL(string: good)), good)
        }
        for bad in [
            "file:///etc/passwd", "javascript:alert(1)", "mailto:a@example.com",
            "rlord-app://page/", "ftp://example.com/", "about:blank", "data:text/html,x",
            "ws://127.0.0.1:7400/", "x-apple.systempreferences:", "ssh://host",
        ] {
            XCTAssertFalse(Links.isWebLink(URL(string: bad)), bad)
        }
        XCTAssertFalse(Links.isWebLink(nil))
    }
}
