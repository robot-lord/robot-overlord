// Remote mode: one paired computer, through the device engine
// (crates/e2e-client, as the phone app runs it) and the bundled remote
// page (RemotePage.swift). Each remote has its own folder (the engine's
// sealed files; its keys, in the keychain, are labelled with it:
// MacKeys.swift), its own engine and its own page,
// so a Mac can be paired with several computers; the window shows one
// (Servers.swift). The engine stays connected while the app runs, window
// or not (the user's call 6): the page's badge and notifications go on.
//
// The shell passes JSON between the page and the engine and serves a few
// of the page's messages itself (`RemoteShell`); it reads the engine's
// `conn` events only to learn the computer's name and whether it is
// paired, for the Server menu.

import AppKit
import Network
import WebKit
import os

private let log = Logger(subsystem: "com.robot-lord.rlord.mac", category: "remote")

/// Page messages on the engine's bridge that the Mac shell serves itself;
/// nil for the engine's.
enum RemoteShell: Equatable {
    /// A pasted pairing code: the engine scans it.
    case pairCode(String)
    /// Answered with the shell's settings (`platform` `macos`).
    case settings
    /// The pasteboard's text, to the page.
    case paste
    case copy(String)
    /// The phone's alone (the camera, dictation, haptics): dropped.
    case drop

    /// Longest pairing code taken (a real one is a few hundred bytes).
    static let maxCode = 4096

    static func parse(_ text: String) -> RemoteShell? {
        guard let data = text.data(using: .utf8),
              let obj = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
              let app = obj["app"] as? String
        else { return nil }
        switch app {
        case "pair_code":
            guard let code = (obj["code"] as? String)?.trimmingCharacters(in: .whitespacesAndNewlines),
                  !code.isEmpty, code.utf8.count <= maxCode
            else { return .drop }
            return .pairCode(code)
        case "settings": return .settings
        case "paste": return .paste
        case "copy":
            guard let t = obj["text"] as? String, t.utf8.count <= ShellMessage.maxCopy else { return .drop }
            return .copy(t)
        case "scan", "haptic", "dictate_start", "dictate_stop", "dictate_cancel", "dictate_warm":
            return .drop
        default: return nil
        }
    }

    /// The answer to `settings`: this shell has no app lock and no
    /// notifications of its own (the desktop page's go through `rlordShell`).
    static let settingsEvent = #"{"event":"settings","platform":"macos","app_lock":false,"notifications":false}"#
}

/// What an engine's `conn` event says about the computer.
struct ConnInfo: Equatable {
    /// The engine's state (`unpaired`, `live`, `revoked`, …).
    var state: String
    /// The computer's name, once paired.
    var host: String?
    /// `revoked` because this Mac's pairing expired (the engine kept the
    /// lifetime its hello gave).
    var expired = false

    var paired: Bool { state != "unpaired" && state != "revoked" && host != nil }

    /// From one engine message, if it is a `conn` event.
    static func parse(_ json: String) -> ConnInfo? {
        guard json.contains(#""event":"conn""#), let data = json.data(using: .utf8),
              let obj = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
              obj["event"] as? String == "conn", let state = obj["state"] as? String
        else { return nil }
        return ConnInfo(state: state, host: obj["host"] as? String, expired: obj["expired"] as? Bool ?? false)
    }
}

/// Engine callbacks, from any engine thread.
final class RemoteListener: Listener, @unchecked Sendable {
    weak var mode: RemoteMode?

    func toPage(json: String) {
        DispatchQueue.main.async { [weak self] in
            MainActor.assumeIsolated { self?.mode?.fromEngine(json) }
        }
    }

    /// The engine's own count notifications: the page's replace them on a
    /// Mac (it runs while the app does), so these are dropped.
    func notify(kind: String, count: UInt32) {}
}

@MainActor
final class RemoteMode: TargetMode {
    let id: String
    var target: Target { .remote(id) }
    /// The remote's folder: `engine/` (its sealed files). Its keys are in
    /// the keychain, labelled with this folder's path (`keyScope`).
    let dir: URL
    /// The name offered for this Mac when pairing.
    let deviceName: String
    private(set) var screen: Screen = .looking
    var webView: WKWebView? { screen == .page ? page?.webView : nil }
    var onChange: (() -> Void)?
    /// The engine said something new about the computer.
    var onConn: ((ConnInfo) -> Void)?
    private(set) var conn: ConnInfo?

    private var engine: Engine?
    private var page: RemotePage?
    /// A notification's route until the page listens.
    private var held = RouteHold()
    private let listener = RemoteListener()
    private var monitor: NWPathMonitor?
    private var lastPath: String?
    private let native: Native

    init(id: String, dir: URL, deviceName: String, native: Native? = nil) {
        self.id = id
        self.dir = dir
        self.deviceName = deviceName
        self.native = native ?? AppNative.shared.native(for: id)
        listener.mode = self
    }

    var engineDir: URL { dir.appendingPathComponent("engine", isDirectory: true) }
    var keyScope: String { dir.standardizedFileURL.path }

    func start() {
        guard engine == nil, !unpaired else { return }
        // The id names the page's data store: the app makes only UUIDs
        // (`ServerList.load` drops any other), so anything else is refused.
        guard let storeID = UUID(uuidString: id) else {
            return show(.failed("The app's record of this computer is damaged. Unpair it and pair again.", detail: id))
        }
        #if !DEBUG
        guard MacKeys.hardware else {
            return show(.failed("This Mac has no Secure Enclave; rlord needs one to keep its keys.", detail: ""))
        }
        #endif
        guard MacKeys.group != nil else {
            return show(.failed("This build of the app can't keep keys in the keychain.", detail: MacKeys.unsigned))
        }
        do {
            try FileManager.default.createDirectory(
                at: engineDir, withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700])
            engine = try Engine(
                dir: engineDir.path, caPem: nil, vault: MacVault(scope: keyScope),
                signers: MacSigners(scope: keyScope), listener: listener)
        } catch {
            return show(.failed("The connection to the other computer couldn't start.", detail: "\(error)"))
        }
        // In front from launch to quit: there is no background on a Mac.
        engine?.lifecycle(foreground: true)
        watchNetwork()
        let p = RemotePage(storeID: storeID, native: native)
        p.onMessage = { [weak self] text in self?.fromPage(text) }
        p.onReady = { [weak self, weak p] in
            if let r = self?.held.ready() { p?.open(route: r) }
        }
        p.onWebView = { [weak self] _ in self?.show(.page) }
        p.onLoadFailed = { [weak self] why in self?.show(.failed(why, detail: "")) }
        page = p
        p.start()
    }

    func stop() {
        monitor?.cancel()
        monitor = nil
        page?.stop()
        page = nil
        engine?.shutdown()
        engine = nil
        native.badge(0)
    }

    func retry() {
        guard !unpaired else { return }
        stop()
        screen = .looking
        start()
    }

    /// A notification's click: the page opens its route, once it listens.
    func open(route: String) {
        if let r = held.open(route, ready: page?.ready == true) { page?.open(route: r) }
    }

    /// A pairing code (a test's launch argument; the page's paste comes
    /// as `pair_code`).
    func scan(_ code: String) {
        engine?.scanned(qr: code, defaultName: deviceName)
    }

    /// Unpair: the engine asks the computer to forget this Mac
    /// (`device.leave`) and forgets it here; its `conn` then says
    /// `unpaired`.
    func unpair() {
        engine?.pageMessage(json: #"{"app":"unpair"}"#)
    }

    /// That computer no longer accepts this Mac (it unpaired or revoked it,
    /// or the pairing expired; the engine has forgotten it): no engine or
    /// page until the user pairs again or removes it, which the window's
    /// screen offers.
    func showUnpaired(_ name: String, expired: Bool) {
        stop()
        show(.unpaired(name, expired: expired))
    }

    private var unpaired: Bool {
        if case .unpaired = screen { return true }
        return false
    }

    /// Everything of this remote goes: the engine, its files and keys, the
    /// page's data store.
    func forget() {
        engine?.wipe()
        stop()
        MacKeys.wipe(scope: keyScope)
        try? FileManager.default.removeItem(at: dir)
        // A window still showing the page lets go of its web view (the
        // store can't be removed while one uses it); the caller shows
        // another server in this same turn anyway.
        show(.looking)
        if let uuid = UUID(uuidString: id) { Self.removeStore(uuid) }
    }

    /// The page's data store goes once nothing uses it: after this turn,
    /// tried again while WebKit still says it is in use, and the error
    /// logged if it never goes.
    static func removeStore(_ uuid: UUID, tries: Int = 6, after: TimeInterval = 0.25) {
        Task { @MainActor in
            var wait = after
            for left in stride(from: tries, to: 0, by: -1) {
                try? await Task.sleep(for: .seconds(wait))
                do {
                    try await WKWebsiteDataStore.remove(forIdentifier: uuid)
                    return
                } catch where left > 1 {
                    wait *= 2
                } catch {
                    log.error(
                        "a forgotten computer's page data (\(uuid.uuidString, privacy: .public)) couldn't be removed: \(String(describing: error), privacy: .public)"
                    )
                }
            }
        }
    }

    private func show(_ s: Screen) {
        screen = s
        onChange?()
    }

    private func watchNetwork() {
        let m = NWPathMonitor()
        m.pathUpdateHandler = { [weak self] path in
            let online = path.status == .satisfied
            // A changed path (wifi to ethernet) redials at once.
            let key = online ? path.availableInterfaces.map(\.name).joined(separator: ",") : "down"
            Task { @MainActor in self?.network(online: online, key: key) }
        }
        m.start(queue: DispatchQueue(label: "rlord.path.\(id)"))
        monitor = m
    }

    private func network(online: Bool, key: String) {
        guard key != lastPath else { return }
        lastPath = key
        engine?.network(online: online)
    }

    // MARK: The bridge

    func fromPage(_ text: String) {
        switch RemoteShell.parse(text) {
        case .pairCode(let code): scan(code)
        case .settings: page?.send(RemoteShell.settingsEvent)
        case .paste:
            let t = NSPasteboard.general.string(forType: .string) ?? ""
            if let data = try? JSONSerialization.data(withJSONObject: ["event": "paste", "text": t]),
               let s = String(data: data, encoding: .utf8)
            {
                page?.send(s)
            }
        case .copy(let t): native.copy(t)
        case .drop: break
        case nil: engine?.pageMessage(json: text)
        }
    }

    func fromEngine(_ json: String) {
        page?.send(json)
        if let c = ConnInfo.parse(json), c != conn {
            conn = c
            onConn?(c)
        }
    }
}
