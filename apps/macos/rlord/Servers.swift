// The servers the window can show: this Mac (local mode) and each paired
// computer (remote mode), and the Server menu that chooses one: the app's
// only native UI beyond the page (the user's call 7 in
// docs/working/mac-app.md). Every paired computer's engine and page run
// while the app does, so the Dock's badge and notifications cover all of
// them; this Mac's starts when first shown (looking it up starts its
// plugin). What the app keeps: `servers.json` in its own folder (the
// chosen server, each remote's id and name).

import AppKit

/// The app's own folder: Application Support's `com.robot-lord.rlord.mac`,
/// or (debug builds) `RLORD_MAC_DATA`, which the tests and `app mac --demo`
/// set to a scratch folder.
enum AppData {
    static var dir: URL {
        #if DEBUG
        if let d = ProcessInfo.processInfo.environment["RLORD_MAC_DATA"], !d.isEmpty {
            return URL(fileURLWithPath: d, isDirectory: true)
        }
        #endif
        let base = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0]
        return base.appendingPathComponent("com.robot-lord.rlord.mac", isDirectory: true)
    }
}

/// A paired computer, as the menu names it.
struct RemoteInfo: Codable, Equatable {
    var id: String
    var name: String
}

/// What `servers.json` keeps.
struct ServerList: Codable, Equatable {
    /// `local`, or a remote's id.
    var chosen: String = Target.local.key
    var remotes: [RemoteInfo] = []

    static func load(_ url: URL) -> ServerList {
        guard let data = try? Data(contentsOf: url),
              var l = try? JSONDecoder().decode(ServerList.self, from: data)
        else { return ServerList() }
        // Only ids the app makes (UUIDs: a folder's name, a data store's id).
        l.remotes = l.remotes.filter { UUID(uuidString: $0.id) != nil }
        if l.chosen != Target.local.key && !l.remotes.contains(where: { $0.id == l.chosen }) {
            l.chosen = Target.local.key
        }
        return l
    }

    func save(_ url: URL) {
        guard let data = try? JSONEncoder().encode(self) else { return }
        try? FileManager.default.createDirectory(
            at: url.deletingLastPathComponent(), withIntermediateDirectories: true,
            attributes: [.posixPermissions: 0o700])
        try? data.write(to: url, options: .atomic)
    }

    /// The menu's name for a server.
    func name(_ t: Target) -> String {
        switch t {
        case .local: "This Mac"
        case .remote(let id): remotes.first { $0.id == id }?.name ?? "Another computer"
        }
    }
}

/// This Mac's name, offered as the device's name when pairing.
func thisMacName() -> String {
    Host.current().localizedName.flatMap { $0.isEmpty ? nil : $0 } ?? "Mac"
}

/// What the server list needs of a paired computer's mode (RemoteMode;
/// tests give their own).
@MainActor
protocol RemoteTarget: TargetMode {
    var id: String { get }
    /// The engine said something new about the computer.
    var onConn: ((ConnInfo) -> Void)? { get set }
    /// A pairing code to scan.
    func scan(_ code: String)
    /// Ask the computer to forget this Mac; its `conn` then says `unpaired`.
    func unpair()
    /// Everything of this remote goes: its engine, files, keys and data store.
    func forget()
}

extension RemoteMode: RemoteTarget {}

@MainActor
final class Servers: NSObject, NSMenuDelegate {
    let window: MainWindow
    private(set) var list: ServerList
    private(set) var shown: Target
    private var local: LocalMode?
    private var remotes: [String: RemoteTarget] = [:]
    /// A remote being paired: not in the list until its engine says it is.
    private(set) var pairing: String?
    /// Remotes seen paired since launch, or unpaired by the user: only
    /// these are dropped when their engine says `unpaired` (never one whose
    /// files merely failed to open).
    private var known: Set<String> = []
    /// `[mac] hotkey` from local mode's look-up.
    var onHotkey: ((String?) -> Void)?
    /// The environment local mode runs rlord with (nil: the login shell's).
    let localEnv: [String: String]?
    /// `servers.json` and the remotes' folders (`AppData`; tests give a
    /// scratch folder).
    private let listFile: URL
    private let remotesDir: URL
    /// A remote's mode, by its id and folder (RemoteMode; tests give their own).
    private let makeRemote: @MainActor (String, URL) -> RemoteTarget

    init(
        window: MainWindow, localEnv: [String: String]? = nil, data: URL = AppData.dir,
        makeRemote: (@MainActor (String, URL) -> RemoteTarget)? = nil
    ) {
        self.window = window
        self.localEnv = localEnv
        listFile = data.appendingPathComponent("servers.json")
        remotesDir = data.appendingPathComponent("remotes", isDirectory: true)
        self.makeRemote = makeRemote ?? { id, dir in RemoteMode(id: id, dir: dir, deviceName: thisMacName()) }
        list = ServerList.load(listFile)
        shown = Target(key: list.chosen)
        super.init()
    }

    /// At launch: every paired computer's engine and page, then the chosen
    /// server in the window. A folder no listed remote owns (a pairing
    /// never finished) is removed, with its keys.
    func launch() {
        let known = Set(list.remotes.map(\.id))
        for name in (try? FileManager.default.contentsOfDirectory(atPath: remotesDir.path)) ?? []
        where !known.contains(name) {
            try? FileManager.default.removeItem(at: remotesDir.appendingPathComponent(name))
        }
        // Keys whose remote's folder is gone (this one's, or a scratch
        // folder's: a demo's, a test's).
        MacKeys.sweep()
        for r in list.remotes { _ = remote(r.id) }
        show(shown)
    }

    func stopAll() {
        local?.stop()
        for r in remotes.values { r.stop() }
    }

    /// The mode for a target, made (and started) if needed.
    func mode(_ t: Target) -> TargetMode {
        switch t {
        case .local:
            if let local { return local }
            let m = LocalMode(env: localEnv)
            m.onHotkey = { [weak self] text in self?.onHotkey?(text) }
            local = m
            m.start()
            return m
        case .remote(let id):
            return remote(id)
        }
    }

    private func remote(_ id: String) -> RemoteTarget {
        if let r = remotes[id] { return r }
        let r = makeRemote(id, remotesDir.appendingPathComponent(id, isDirectory: true))
        r.onConn = { [weak self, weak r] c in
            guard let self, let r else { return }
            self.conn(r, c)
        }
        remotes[id] = r
        r.start()
        return r
    }

    /// The user's choice in the Server menu: the one way a pairing left
    /// before it finished is dropped (a notification's click, or another
    /// remote going, keeps it, under "Pairing…").
    func choose(_ t: Target) {
        if let p = pairing, t != .remote(p) {
            pairing = nil
            remotes.removeValue(forKey: p)?.forget()
        }
        show(t)
    }

    func show(_ t: Target) {
        shown = t
        if list.chosen != t.key, t == .local || list.remotes.contains(where: { $0.id == t.key }) {
            list.chosen = t.key
            list.save(listFile)
        }
        window.show(mode(t), server: list.name(t))
    }

    /// "Pair with Another Computer…": a new remote's page, which asks for
    /// the code (`code`: given at once, a test's launch argument).
    func pairNew(code: String? = nil) {
        if let p = pairing, let r = remotes[p] {
            show(.remote(p))
            if let code { r.scan(code) }
            return
        }
        let id = UUID().uuidString
        pairing = id
        let r = remote(id)
        show(.remote(id))
        if let code { r.scan(code) }
    }

    /// "Unpair …": the shown computer, after the user confirms.
    func unpairShown() {
        guard case .remote(let id) = shown, let r = remotes[id] else { return }
        let alert = NSAlert()
        alert.messageText = "Unpair \(list.name(shown))?"
        alert.informativeText = "This Mac forgets that computer and asks it to forget this Mac. If that computer is offline, revoke this Mac there too. To use it again, pair again."
        alert.addButton(withTitle: "Unpair")
        alert.addButton(withTitle: "Cancel")
        alert.beginSheetModal(for: window.window) { [weak self] resp in
            guard resp == .alertFirstButtonReturn else { return }
            MainActor.assumeIsolated {
                self?.known.insert(id)
                r.unpair()
                // The engine says `unpaired` once the computer answered (or
                // at once when it isn't reachable); a few seconds at most.
                DispatchQueue.main.asyncAfter(deadline: .now() + 8) {
                    MainActor.assumeIsolated { self?.drop(id) }
                }
            }
        }
    }

    /// A remote goes: out of the list, its files with it.
    private func drop(_ id: String) {
        guard let r = remotes.removeValue(forKey: id) else { return }
        r.forget()
        list.remotes.removeAll { $0.id == id }
        if pairing == id { pairing = nil }
        if shown == .remote(id) {
            list.chosen = Target.local.key
            list.save(listFile)
            show(list.remotes.first.map { .remote($0.id) } ?? .local)
        } else {
            list.save(listFile)
        }
    }

    /// What a remote's engine said about its computer.
    private func conn(_ r: RemoteTarget, _ c: ConnInfo) {
        let listed = list.remotes.firstIndex { $0.id == r.id }
        if c.state == "revoked", listed != nil {
            // The computer removed this Mac (`rlord relay revoke`): the
            // engine has already forgotten it, so it goes as an unpaired
            // one does.
            drop(r.id)
        } else if c.paired, let host = c.host {
            known.insert(r.id)
            if let i = listed {
                if list.remotes[i].name != host {
                    list.remotes[i].name = host
                    list.save(listFile)
                }
            } else {
                // Paired just now.
                list.remotes.append(RemoteInfo(id: r.id, name: host))
                if pairing == r.id { pairing = nil }
                if shown == .remote(r.id) { list.chosen = r.id }
                list.save(listFile)
            }
            if shown == .remote(r.id) { window.server = host }
        } else if c.state == "unpaired", listed != nil, known.contains(r.id) {
            // Unpaired (here, or the computer removed it as it left).
            drop(r.id)
        }
    }

    /// A notification's click: that server, then its page opens the route.
    func open(route: String, server: String) {
        let t = Target(key: server)
        guard t == .local || remotes[server] != nil else { return }
        if t != shown { show(t) }
        mode(t).open(route: route)
    }

    // MARK: The Server menu

    /// The menu's items, built each time it opens.
    func menuNeedsUpdate(_ menu: NSMenu) {
        menu.removeAllItems()
        func add(_ title: String, _ target: Target) {
            let i = NSMenuItem(title: title, action: #selector(chooseItem(_:)), keyEquivalent: "")
            i.target = self
            i.representedObject = target.key
            i.state = shown == target ? .on : .off
            menu.addItem(i)
        }
        add("This Mac", .local)
        for r in list.remotes { add(r.name, .remote(r.id)) }
        if let p = pairing { add("Pairing…", .remote(p)) }
        menu.addItem(.separator())
        let pair = NSMenuItem(title: "Pair with Another Computer…", action: #selector(pairItem), keyEquivalent: "")
        pair.target = self
        menu.addItem(pair)
        if case .remote(let id) = shown, list.remotes.contains(where: { $0.id == id }) {
            let un = NSMenuItem(
                title: "Unpair \(list.name(shown))…", action: #selector(unpairItem), keyEquivalent: "")
            un.target = self
            menu.addItem(un)
        }
    }

    @objc private func chooseItem(_ item: NSMenuItem) {
        guard let key = item.representedObject as? String else { return }
        choose(Target(key: key))
        window.bringForward()
    }

    @objc private func pairItem() {
        pairNew()
        window.bringForward()
    }

    @objc private func unpairItem() { unpairShown() }
}
