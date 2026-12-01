// The shell's own logic: the key and vault wrappers (on the simulator,
// the software fallback), the page's asset table and headers, and the
// bridge's message routing and navigation rules.

import CryptoKit
import RlordDictation
import Security
import UIKit
import XCTest

@testable import rlord

final class KeysTests: XCTestCase {
    let label = "test-\(UUID().uuidString)"

    override func tearDown() {
        EnclaveSigners().delete(label: label)
    }

    func testSignerMakesAKeyAndSignsDER() throws {
        let s = EnclaveSigners()
        let pub = try s.create(label: label)
        XCTAssertEqual(pub.count, 65)
        XCTAssertEqual(pub.first, 0x04)
        XCTAssertEqual(try s.publicKey(label: label), pub)
        let msg = Data("transcript".utf8)
        let sig = try s.sign(label: label, msg: msg)
        XCTAssertEqual(sig.first, 0x30, "DER: the engine converts it")
        // The signature verifies under the public key.
        let attrs: [String: Any] = [
            kSecAttrKeyType as String: kSecAttrKeyTypeECSECPrimeRandom,
            kSecAttrKeyClass as String: kSecAttrKeyClassPublic,
        ]
        let key = try XCTUnwrap(SecKeyCreateWithData(pub as CFData, attrs as CFDictionary, nil))
        XCTAssertTrue(SecKeyVerifySignature(key, .ecdsaSignatureMessageX962SHA256, msg as CFData, sig as CFData, nil))
    }

    func testCreateReplacesAndDeleteForgets() throws {
        let s = EnclaveSigners()
        let a = try s.create(label: label)
        let b = try s.create(label: label)
        XCTAssertNotEqual(a, b)
        XCTAssertEqual(try s.publicKey(label: label), b)
        s.delete(label: label)
        XCTAssertThrowsError(try s.publicKey(label: label))
        XCTAssertThrowsError(try s.sign(label: label, msg: Data()))
    }

    /// The Apple Silicon simulator passes the Mac's Secure Enclave
    /// through, so the hardware path runs here too when it is there.
    func testHardwareIsTheEnclave() {
        XCTAssertEqual(EnclaveSigners().hardware(), SecureEnclave.isAvailable)
    }

    func testVaultRoundTrips() throws {
        let v = EnclaveVault()
        let plain = Data((0..<300).map { UInt8($0 % 251) })
        let sealed = try v.seal(plain: plain)
        XCTAssertNotEqual(sealed, plain)
        XCTAssertEqual(try v.unseal(sealed: sealed), plain)
        var tampered = sealed
        tampered[tampered.count - 1] ^= 1
        XCTAssertThrowsError(try v.unseal(sealed: tampered))
    }
}

final class PageAssetsTests: XCTestCase {
    let root = URL(fileURLWithPath: "/page")

    func manifest(_ s: String) -> PageAssets? { PageAssets.parse(root: root, manifest: Data(s.utf8)) }

    func testListedFilesOnly() throws {
        let a = try XCTUnwrap(manifest(
            #"{"index":"/index.html","files":[{"path":"/index.html","type":"text/html"},{"path":"/assets/a.js","type":"text/javascript"}]}"#))
        XCTAssertEqual(a.lookup("/")?.1, "text/html")
        XCTAssertEqual(a.lookup("/")?.0.path, "/page/index.html")
        XCTAssertEqual(a.lookup("/assets/a.js")?.1, "text/javascript")
        XCTAssertNil(a.lookup("/assets/b.js"))
        XCTAssertNil(a.lookup("/manifest.json"))
        XCTAssertNil(a.lookup("/../etc/passwd"))
    }

    func testBadManifestsAreRefused() {
        XCTAssertNil(manifest(#"{"files":[{"path":"/../x","type":"text/html"}],"index":"/../x"}"#))
        XCTAssertNil(manifest(#"{"files":[{"path":"relative.html","type":"text/html"}]}"#))
        XCTAssertNil(manifest(#"{"files":[{"path":"//host/x","type":"text/html"}]}"#))
        XCTAssertNil(manifest(#"{"files":[{"path":"/a.html","type":"text/html"}],"index":"/b.html"}"#))
        XCTAssertNil(manifest("not json"))
    }

    func testTheBundledPageIsThere() throws {
        let a = try XCTUnwrap(PageAssets.load(), "the app bundle carries page/manifest.json")
        let (file, type) = try XCTUnwrap(a.lookup("/"))
        XCTAssertTrue(type.hasPrefix("text/html"), type)
        XCTAssertTrue(FileManager.default.fileExists(atPath: file.path))
    }

    /// The shell's header policy is the page's own (app.html, carried in
    /// the manifest), directive for directive.
    func testThePolicyMatchesThePages() throws {
        let url = try XCTUnwrap(Bundle.main.resourceURL?.appendingPathComponent("page/manifest.json"))
        let obj = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(contentsOf: url)) as? [String: Any])
        let page = try XCTUnwrap(obj["csp"] as? String)
        func directives(_ p: String) -> Set<String> {
            Set(p.split(separator: ";").map { $0.trimmingCharacters(in: .whitespaces) }.filter { !$0.isEmpty })
        }
        XCTAssertEqual(directives(page), directives(pagePolicy))
    }

    func testEveryResponseCarriesThePolicy() {
        let h = PageSchemeHandler.headers(type: "text/html")
        let csp = h["Content-Security-Policy"] ?? ""
        XCTAssertTrue(csp.contains("connect-src 'none'"))
        XCTAssertTrue(csp.contains("trusted-types 'none'"))
        XCTAssertTrue(csp.contains("require-trusted-types-for 'script'"))
        XCTAssertTrue(csp.contains("default-src 'none'"))
        XCTAssertFalse(csp.contains("unsafe"))
        XCTAssertEqual(h["X-Content-Type-Options"], "nosniff")
        XCTAssertEqual(h["Content-Type"], "text/html")
    }
}

@MainActor
final class BridgeTests: XCTestCase {
    func testTheShellServesOnlyScanSettingsTheClipboardDictationAndHaptics() {
        XCTAssertEqual(Shell.shellMessage(#"{"app":"scan"}"#), .scan)
        XCTAssertEqual(Shell.shellMessage(#"{"app":"paste"}"#), .paste)
        XCTAssertEqual(Shell.shellMessage(#"{"app":"copy","text":"a b"}"#), .copy("a b"))
        XCTAssertNil(Shell.shellMessage(#"{"app":"copy"}"#))
        XCTAssertEqual(
            Shell.shellMessage(#"{"app":"settings","app_lock":false}"#),
            .settings(appLock: false, notifications: nil))
        XCTAssertEqual(Shell.shellMessage(#"{"app":"settings"}"#), .settings(appLock: nil, notifications: nil))
        XCTAssertEqual(
            Shell.shellMessage(#"{"app":"settings","input_mode":"keys"}"#),
            .settings(appLock: nil, notifications: nil, inputMode: "keys"))
        XCTAssertEqual(
            Shell.shellMessage(#"{"app":"settings","input_mode":"terminal"}"#),
            .settings(appLock: nil, notifications: nil, inputMode: "terminal"))
        XCTAssertEqual(
            Shell.shellMessage(#"{"app":"settings","input_mode":"loud"}"#),
            .settings(appLock: nil, notifications: nil, inputMode: nil))
        XCTAssertEqual(Shell.shellMessage(#"{"app":"dictate_start"}"#), .dictateStart)
        XCTAssertEqual(Shell.shellMessage(#"{"app":"dictate_stop"}"#), .dictateStop)
        XCTAssertEqual(Shell.shellMessage(#"{"app":"dictate_cancel"}"#), .dictateCancel)
        XCTAssertEqual(Shell.shellMessage(#"{"app":"dictate_warm"}"#), .dictateWarm)
        XCTAssertEqual(Shell.shellMessage(#"{"app":"haptic","kind":"warning"}"#), .haptic(.warning))
        XCTAssertEqual(Shell.shellMessage(#"{"app":"haptic","kind":"error"}"#), .haptic(.error))
        // An unknown kind is the shell's, and dropped: never the engine's.
        XCTAssertEqual(Shell.shellMessage(#"{"app":"haptic","kind":"tap"}"#), .haptic(nil))
        XCTAssertEqual(Shell.shellMessage(#"{"app":"haptic"}"#), .haptic(nil))
        XCTAssertEqual(Shell.Haptic.warning.feedback, .warning)
        XCTAssertEqual(Shell.Haptic.error.feedback, .error)
        // Everything else is the engine's, untouched.
        XCTAssertNil(Shell.shellMessage(#"{"app":"ready"}"#))
        XCTAssertNil(Shell.shellMessage(#"{"app":"unpair"}"#))
        XCTAssertNil(Shell.shellMessage(#"{"id":1,"op":"snapshot","args":{}}"#))
        XCTAssertNil(Shell.shellMessage("not json"))
    }

    /// The terminal's text input: no accessory bar, no smart punctuation.
    func testTheTerminalsInputHasNoAccessoryBarOrSmartPunctuation() throws {
        let web = WebController()
        let content = try XCTUnwrap(TerminalInput.contentView(of: web.webView))
        XCTAssertTrue(NSStringFromClass(type(of: content)).hasSuffix(TerminalInput.suffix))
        XCTAssertNil(content.inputAccessoryView)
        let traits = try XCTUnwrap(content as? UITextInputTraits)
        XCTAssertEqual(traits.smartQuotesType, UITextSmartQuotesType.no)
        XCTAssertEqual(traits.smartDashesType, UITextSmartDashesType.no)
        // A second web view reuses the class.
        let other = WebController()
        XCTAssertEqual(
            NSStringFromClass(type(of: try XCTUnwrap(TerminalInput.contentView(of: other.webView)))),
            NSStringFromClass(type(of: content)))
    }

    func testNavigationFirstLoadAndSameDocumentOnly() {
        let web = WebController()
        let page = URL(string: "rlord-app://page/")!
        XCTAssertFalse(web.allow(URL(string: "https://example.com/"), current: nil))
        XCTAssertTrue(web.allow(page, current: nil), "the first load")
        XCTAssertFalse(web.allow(URL(string: "rlord-app://page/other.html"), current: page))
        XCTAssertTrue(web.allow(URL(string: "rlord-app://page/#/session/x"), current: page))
        XCTAssertFalse(web.allow(URL(string: "rlord-app://evil/#x"), current: page))
        XCTAssertFalse(web.allow(URL(string: "https://example.com/#x"), current: page))
    }
}

final class BackgroundTests: XCTestCase {
    final class Quiet: Listener, @unchecked Sendable {
        func toPage(json: String) {}
        func notify(kind: String, count: UInt32) {}
    }

    /// The real engine behind the FFI: with nothing paired, a background
    /// check returns at once without touching the network.
    func testAnUnpairedEngineChecksNothing() async throws {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: dir) }
        let engine = try Engine(
            dir: dir.path, caPem: nil, vault: EnclaveVault(), signers: EnclaveSigners(), listener: Quiet())
        defer { engine.shutdown() }
        let start = Date()
        // Off the main thread, as the refresh task runs it.
        let r = await Task.detached { engine.backgroundCheck(budgetMs: 5_000) }.value
        XCTAssertEqual(r.outcome, "not_paired")
        XCTAssertFalse(r.reached)
        XCTAssertFalse(r.handshake)
        XCTAssertLessThan(Date().timeIntervalSince(start), 2)
    }

    /// A notification is a count, never a session's name.
    func testANotificationSaysACount() {
        XCTAssertEqual(PageListener.text(kind: "waiting", count: 1), "1 session needs you")
        XCTAssertEqual(PageListener.text(kind: "waiting", count: 3), "3 sessions need you")
        XCTAssertNil(PageListener.text(kind: "waiting", count: 0))
        XCTAssertNil(PageListener.text(kind: "other", count: 2))
    }
}

/// Dictation's own logic, without the microphone or the model (the
/// simulator may have neither).
@MainActor
final class DictationTests: XCTestCase {
    func testEventsHaveThePagesShape() {
        let e = Dictation.event("listening", text: "hi")
        XCTAssertEqual(e["event"] as? String, "dictation")
        XCTAssertEqual(e["state"] as? String, "listening")
        XCTAssertEqual(e["text"] as? String, "hi")
        XCTAssertNil(Dictation.event("idle")["text"])
        let f = Dictation.failure(.noModel, "none")
        XCTAssertEqual(f["state"] as? String, "error")
        XCTAssertEqual(f["error"] as? String, "no_model")
        XCTAssertEqual(f["message"] as? String, "none")
        XCTAssertEqual(Dictation.Failure.denied.rawValue, "denied")
    }

    func testAModelFolderIsCompleteOnlyWithEveryFile() throws {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent("model-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: dir) }
        XCTAssertFalse(Transcriber.complete(dir))
        for f in Transcriber.requiredFiles.dropLast() {
            try Data().write(to: dir.appendingPathComponent(f))
        }
        XCTAssertFalse(Transcriber.complete(dir))
        try Data().write(to: dir.appendingPathComponent(Transcriber.requiredFiles.last!))
        XCTAssertTrue(Transcriber.complete(dir))
    }

    func testABundleWithoutTheModelHasNone() {
        XCTAssertNil(DictationModel.bundled(Bundle(for: Self.self)))
    }

    func testStartingWithoutAModelSaysSo() {
        let d = Dictation()
        d.modelDir = { nil }
        var got: [[String: Any]] = []
        d.send = { got.append($0) }
        d.warm()
        d.announce()
        XCTAssertTrue(got.isEmpty, "no model: nothing to warm or say")
        d.start()
        XCTAssertEqual(got.first?["error"] as? String, "no_model")
        XCTAssertEqual(d.state, .idle)
    }

    func testKeysDoesNotWarmTheModel() {
        XCTAssertTrue(Shell.warmsDictation(inputMode: nil), "the dock is the default")
        XCTAssertTrue(Shell.warmsDictation(inputMode: "dock"))
        XCTAssertTrue(Shell.warmsDictation(inputMode: "voice"))
        // (Keys is read as the dock now: it has the microphone.)
        XCTAssertTrue(Shell.warmsDictation(inputMode: "keys"))
        XCTAssertFalse(Shell.warmsDictation(inputMode: "terminal"))
    }

    func testTheInstallKeyIsTheBundlesPathAndBuild() {
        let key = DictationModel.install()
        XCTAssertTrue(key.hasPrefix(Bundle.main.bundlePath + "#"), key)
    }
}

/// The model's state machine: warm-up, a tap while it loads, a failed
/// load and Retry, a memory warning. A stand-in model and microphone.
@MainActor
final class DictationModelTests: XCTestCase {
    /// Holds the stand-in model's load until opened.
    actor Gate {
        private var open = false
        private var waiting: [CheckedContinuation<Void, Never>] = []
        func wait() async {
            if open { return }
            await withCheckedContinuation { waiting.append($0) }
        }
        func release() {
            open = true
            waiting.forEach { $0.resume() }
            waiting = []
        }
    }

    final class Count: @unchecked Sendable {
        private let lock = NSLock()
        private var n = 0
        func bump() { lock.lock(); n += 1; lock.unlock() }
        var value: Int { lock.lock(); defer { lock.unlock() }; return n }
    }

    struct Words: SpeechModel {
        func transcribe(_ samples: [Float]) async throws -> String {
            samples.isEmpty ? "" : "\(samples.count) samples"
        }
    }

    struct Broken: Error {}

    var d: Dictation!
    var got: [[String: Any]] = []
    var gate: Gate!
    let loads = Count()
    var defaults: UserDefaults!
    let suite = "rlord-tests-\(UUID().uuidString)"
    var buffer: SampleBuffer?
    var micStops = 0
    var cues: [Dictation.Cue] = []
    var prepared = 0

    override func setUp() async throws {
        defaults = UserDefaults(suiteName: suite)
        gate = Gate()
        d = Dictation()
        d.defaults = defaults
        d.install = "/app#1"
        d.modelDir = { URL(fileURLWithPath: "/model") }
        d.partialEvery = .milliseconds(10)
        let gate = gate!, loads = loads
        d.loadModel = { _ in
            loads.bump()
            await gate.wait()
            return Words()
        }
        d.mic = Microphone(
            permission: { true },
            start: { [weak self] b in self?.buffer = b },
            stop: { [weak self] in self?.micStops += 1 })
        d.send = { [weak self] in self?.got.append($0) }
        d.prepareCue = { [weak self] in self?.prepared += 1 }
        d.cue = { [weak self] in self?.cues.append($0) }
    }

    override func tearDown() async throws {
        defaults.removePersistentDomain(forName: suite)
    }

    /// The model states sent, in order (`first` marked).
    var models: [String] {
        got.filter { $0["state"] as? String == "model" }.map {
            ($0["model"] as? String ?? "?") + (($0["first"] as? Bool) == true ? "+first" : "")
        }
    }

    func until(_ what: String, _ cond: @escaping () -> Bool) async {
        var tries = 0
        while !cond(), tries < 300 {
            tries += 1
            try? await Task.sleep(for: .milliseconds(10))
        }
        let ok = cond()
        XCTAssertTrue(ok, what)
    }

    func testWarmLoadsOnceAndSaysSo() async {
        d.warm()
        d.warm()
        d.announce()
        XCTAssertEqual(d.model, .loading)
        XCTAssertEqual(models, ["loading+first", "loading+first"], "the first load of this install")
        await gate.release()
        await until("ready") { self.d.model == .ready }
        d.warm()
        XCTAssertEqual(loads.value, 1, "never loaded twice")
        XCTAssertEqual(models.last, "ready")
        XCTAssertEqual(defaults.string(forKey: Dictation.loadedKey), "/app#1")
    }

    func testALaterLoadOfTheSameInstallIsNotTheFirst() async {
        defaults.set("/app#1", forKey: Dictation.loadedKey)
        d.warm()
        XCTAssertEqual(models, ["loading"])
        // A new install (or build) is a first load again.
        let other = Dictation()
        other.defaults = defaults
        other.install = "/app-2#1"
        other.modelDir = d.modelDir
        other.loadModel = d.loadModel
        var said: [[String: Any]] = []
        other.send = { said.append($0) }
        other.warm()
        XCTAssertEqual(said.last?["first"] as? Bool, true)
        await gate.release()
    }

    func testATapWhileLoadingRecordsAtOnceAndPreviewsWhenReady() async {
        d.warm()
        d.start()
        await until("listening") { self.got.contains { $0["state"] as? String == "listening" } }
        let listening = got.first { $0["state"] as? String == "listening" }
        XCTAssertEqual(listening?["model"] as? String, "loading")
        XCTAssertEqual(listening?["first"] as? Bool, true)
        buffer?.append([Float](repeating: 0, count: 16_000))
        // No text while it loads.
        try? await Task.sleep(for: .milliseconds(100))
        XCTAssertFalse(got.contains { ($0["text"] as? String)?.isEmpty == false })
        await gate.release()
        await until("text so far") { self.got.contains { $0["text"] as? String == "16000 samples" } }
        let partial = got.first { $0["text"] as? String == "16000 samples" }
        XCTAssertEqual(partial?["model"] as? String, "ready")
        XCTAssertNil(partial?["first"])
        XCTAssertEqual(loads.value, 1, "the tap shared the warm-up's load")
        d.stop()
        await until("done") { self.got.last?["state"] as? String == "done" }
        XCTAssertEqual(d.state, .idle)
        XCTAssertEqual(micStops, 1)
    }

    func testStoppingBeforeTheModelIsReadyWaitsForIt() async {
        d.start()
        await until("listening") { self.d.state == .listening && self.buffer != nil }
        buffer?.append([Float](repeating: 0, count: 8_000))
        d.stop()
        XCTAssertEqual(got.last?["state"] as? String, "working")
        await gate.release()
        await until("done") { self.got.last?["state"] as? String == "done" }
        XCTAssertEqual(got.last?["text"] as? String, "8000 samples")
    }

    func testAFailedLoadSaysSoAndRetryLoadsAgain() async {
        let loads = loads
        d.loadModel = { _ in
            loads.bump()
            throw Broken()
        }
        d.warm()
        await until("failed") { self.d.model == .failed }
        XCTAssertEqual(models, ["loading+first", "failed"])
        XCTAssertNil(defaults.string(forKey: Dictation.loadedKey), "not loaded: still the first")
        d.loadModel = { _ in
            loads.bump()
            return Words()
        }
        d.warm()
        await until("ready") { self.d.model == .ready }
        XCTAssertEqual(loads.value, 2)
        XCTAssertEqual(models.suffix(2), ["loading+first", "ready"])
    }

    func testAFailedLoadWhileListeningCancels() async {
        d.loadModel = { _ in throw Broken() }
        d.start()
        await until("idle") { self.got.contains { $0["state"] as? String == "idle" } }
        XCTAssertEqual(d.state, .idle)
        XCTAssertEqual(d.model, .failed)
        XCTAssertFalse(got.contains { $0["state"] as? String == "error" }, "the failed model says it, with Retry")
    }

    // The haptics: recording live, stopped at the limit, failed; never the
    // user's own Done or cancel.

    func testRecordingIsFeltOnceTheMicrophoneIsOnAndDoneIsNot() async {
        await gate.release()
        d.start()
        XCTAssertEqual(prepared, 1, "readied at the tap")
        await until("listening") { self.d.state == .listening && self.buffer != nil }
        XCTAssertEqual(cues, [.recording])
        buffer?.append([Float](repeating: 0, count: 8_000))
        d.stop()
        await until("done") { self.got.last?["state"] as? String == "done" }
        XCTAssertEqual(cues, [.recording], "the user's Done is not felt")
        d.start()
        await until("recording again") { self.cues.count == 2 }
        d.cancel()
        try? await Task.sleep(for: .milliseconds(50))
        XCTAssertEqual(cues, [.recording, .recording], "nor their cancel")
    }

    func testAMicrophoneThatDoesntStartIsAFailure() async {
        d.mic.start = { _ in throw Broken() }
        d.start()
        await until("error") { self.got.contains { $0["state"] as? String == "error" } }
        XCTAssertEqual(cues, [.failed])
    }

    func testDeniedAccessIsNotFelt() async {
        d.mic.permission = { false }
        d.start()
        await until("error") { self.got.contains { $0["error"] as? String == "denied" } }
        XCTAssertEqual(cues, [], "the user just answered the prompt")
    }

    func testStoppingAtTheLimitIsAWarning() async {
        await gate.release()
        d.maxSeconds = 1
        d.start()
        await until("listening") { self.d.state == .listening && self.buffer != nil }
        buffer?.append([Float](repeating: 0, count: 17_000))
        await until("done") { self.got.last?["state"] as? String == "done" }
        XCTAssertEqual(cues, [.recording, .limit])
    }

    func testAFailedLastPassIsAnError() async {
        struct Fails: SpeechModel {
            func transcribe(_ samples: [Float]) async throws -> String { throw Broken() }
        }
        d.loadModel = { _ in Fails() }
        d.partialEvery = .seconds(60)
        d.start()
        await until("listening") { self.d.state == .listening && self.buffer != nil }
        buffer?.append([Float](repeating: 0, count: 8_000))
        d.stop()
        await until("error") { self.got.last?["state"] as? String == "error" }
        XCTAssertEqual(cues, [.recording, .failed])
    }

    func testAFailedLoadWhileListeningIsAnError() async {
        d.loadModel = { _ in throw Broken() }
        d.start()
        await until("idle") { self.got.contains { $0["state"] as? String == "idle" } }
        XCTAssertEqual(cues, [.recording, .failed])
    }

    func testAStopWhileTheLoadFailsIsTheFailedModelNotAnError() async {
        let gate = gate!
        d.loadModel = { _ in
            await gate.wait()
            throw Broken()
        }
        d.start()
        await until("listening") { self.d.state == .listening && self.buffer != nil }
        buffer?.append([Float](repeating: 0, count: 8_000))
        d.stop()
        await gate.release()
        await until("idle") { self.d.state == .idle }
        // The stop's last pass heard of the failed load after the model's
        // state said so, whichever of its awaiters ran first.
        XCTAssertEqual(d.model, .failed)
        let said = got.compactMap { $0["state"] as? String }.filter { $0 != "model" }
        XCTAssertEqual(said.suffix(2), ["working", "idle"])
        XCTAssertFalse(got.contains { $0["state"] as? String == "error" }, "the failed model says it, with Retry")
    }

    func testAudioTakenAwayStopsAndKeepsWhatWasSaid() async {
        var lost: (@MainActor () -> Void)?
        d.mic.watch = { lost = $0 }
        await gate.release()
        d.start()
        await until("listening") { self.d.state == .listening && self.buffer != nil && lost != nil }
        buffer?.append([Float](repeating: 0, count: 8_000))
        lost?()
        await until("done") { self.got.last?["state"] as? String == "done" }
        XCTAssertEqual(got.last?["text"] as? String, "8000 samples")
        XCTAssertEqual(cues, [.recording, .limit], "felt as stopping by itself")
        XCTAssertEqual(micStops, 1)
        // A late call (after it stopped) does nothing.
        let n = got.count
        lost?()
        XCTAssertEqual(got.count, n)
        XCTAssertEqual(cues, [.recording, .limit])
        XCTAssertEqual(micStops, 1)
    }

    func testAStopHandsBackItsLastPass() async {
        await gate.release()
        XCTAssertNil(d.stop(), "not listening: nothing to wait for")
        d.start()
        await until("listening") { self.d.state == .listening && self.buffer != nil }
        buffer?.append([Float](repeating: 0, count: 8_000))
        let pass = d.stop()
        XCTAssertNotNil(pass)
        await pass?.value
        XCTAssertEqual(got.last?["state"] as? String, "done")
    }

    func testAMemoryWarningLetsAnIdleModelGo() async {
        d.warm()
        d.release()
        XCTAssertEqual(d.model, .loading, "not while it loads")
        await gate.release()
        await until("ready") { self.d.model == .ready }
        d.start()
        await until("listening") { self.d.state == .listening && self.buffer != nil }
        d.release()
        XCTAssertEqual(d.model, .ready, "not while it is in use")
        d.cancel()
        d.release()
        XCTAssertEqual(d.model, .cold)
        XCTAssertEqual(models.last, "cold")
        d.warm()
        await until("ready again") { self.d.model == .ready }
        XCTAssertEqual(loads.value, 2)
    }
}

/// The back swipe from the screen's left edge (the shell's, over the terminal).
final class EdgeSwipeTests: XCTestCase {
    func testTheEdgeSwipeTellsThePageToGoBack() throws {
        let data = try XCTUnwrap(WebController.backEvent.data(using: .utf8))
        let obj = try XCTUnwrap(try JSONSerialization.jsonObject(with: data) as? [String: Any])
        XCTAssertEqual(obj["event"] as? String, "back")
        XCTAssertEqual(obj.count, 1)
        // Far enough, or a flick; not a twitch at the edge.
        XCTAssertTrue(WebController.edgeSwipeGoesBack(translation: 120, velocity: 0))
        XCTAssertTrue(WebController.edgeSwipeGoesBack(translation: 40, velocity: 800))
        XCTAssertFalse(WebController.edgeSwipeGoesBack(translation: 40, velocity: 100))
        XCTAssertFalse(WebController.edgeSwipeGoesBack(translation: 10, velocity: 900))
    }

    @MainActor
    func testTheEdgeSwipeSitsOnTheWebView() {
        let c = WebController()
        let pans = (c.webView.gestureRecognizers ?? []).filter {
            type(of: $0) == UIPanGestureRecognizer.self && $0.delegate === c
        }
        XCTAssertEqual(pans.count, 1)
        XCTAssertTrue(pans.first?.cancelsTouchesInView ?? false)
        XCTAssertEqual(WebController.edgeWidth, 20)
        XCTAssertFalse(WebController.edgeSwipeNote.isEmpty)
        print("rlord: the edge swipe is \(WebController.edgeSwipeNote)")
    }
}
