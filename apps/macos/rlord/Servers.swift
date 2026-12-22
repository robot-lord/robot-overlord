// The servers the window can show: this Mac (local mode) and each paired
// computer (remote mode), and the Server menu that chooses one: the app's
// only native UI beyond the page (the user's call 7 in
// docs/working/mac-app.md). Every paired computer's engine and page run
// while the app does, so the Dock's badge and notifications cover all of
// them; this Mac's starts when first shown (looking it up starts its
// plugin). What the app keeps: `servers.json` in its own folder (the
// chosen server, each remote's id and name, and whether that computer
// unpaired this Mac or the pairing expired).

import AppKit
import os

private let log = Logger(subsystem: "com.robot-lord.rlord.mac", category: "servers")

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
    /// That computer unpaired or revoked this Mac from its side: kept,
    /// with "Pair again" and "Remove" in place of its page (the user's
    /// call), until the user picks one.
    var unpaired = false
    /// Unpaired because the pairing's lifetime ended (the screen says it
    /// expired).
    var expired = false

    init(id: String, name: String, unpaired: Bool = false, expired: Bool = false) {
        self.id = id
        self.name = name
        self.unpaired = unpaired
        self.expired = expired
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(String.self, forKey: .id)
        name = try c.decode(String.self, forKey: .name)
        unpaired = try c.decodeIfPresent(Bool.self, forKey: .unpaired) ?? false
        expired = try c.decodeIfPresent(Bool.self, forKey: .expired) ?? false
    }
}

/// What `servers.json` keeps.
struct ServerList: Codable, Equatable {
    /// `local`, or a remote's id.
    var chosen: String = Target.local.key
    var remotes: [RemoteInfo] = []

    /// What reading `servers.json` found.
    enum Read: Equatable {
        /// No file: a first launch.
        case missing
        case ok(ServerList)
        /// A file that can't be read or decoded (why).
        case bad(String)
    }

    /// The list, or an empty one when there is none or it can't be read.
    static func load(_ url: URL) -> ServerList {
        if case .ok(let l) = read(url) { return l }
        return ServerList()
    }

    static func read(_ url: URL) -> Read {
        guard FileManager.default.fileExists(atPath: url.path) else { return .missing }
        let data: Data
        do {
            data = try Data(contentsOf: url)
        } catch {
            return .bad("\(error)")
        }
        var l: ServerList
        do {
            l = try JSONDecoder().decode(ServerList.self, from: data)
        } catch {
            return .bad("\(error)")
        }
        // Only ids the app makes (UUIDs: a folder's name, a data store's id).
        l.remotes = l.remotes.filter { UUID(uuidString: $0.id) != nil }
        if l.chosen != Target.local.key && !l.remotes.contains(where: { $0.id == l.chosen }) {
            l.chosen = Target.local.key
        }
        return .ok(l)
    }

    /// A bad `servers.json` is kept aside, beside it: `servers.json.bad`,
    /// or with a number when that is taken. Nil when it couldn't be moved.
    static func setAside(_ url: URL) -> URL? {
        let fm = FileManager.default
        var n = 0
        while true {
            let to = URL(fileURLWithPath: url.path + ".bad" + (n == 0 ? "" : ".\(n)"))
            if !fm.fileExists(atPath: to.path) {
                return (try? fm.moveItem(at: url, to: to)) != nil ? to : nil
            }
            n += 1
        }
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
    /// That computer no longer accepts this Mac: the engine and page stop,
    /// and the window shows the unpaired screen (`Screen.unpaired`), saying
    /// the pairing expired when it did.
    func showUnpaired(_ name: String, expired: Bool)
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
    /// The unpaired remote that pairing replaces once it succeeds ("Pair
    /// again"): it takes that one's place in the list.
    private(set) var replacing: String?
    /// Remotes seen paired since launch: only these are marked unpaired
    /// when their engine says `unpaired` (never one whose files merely
    /// failed to open).
    private var known: Set<String> = []
    /// Remotes the user unpaired from the menu: dropped, not kept.
    private var leaving: Set<String> = []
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
    /// Removes keys whose remote's folder is gone (`MacKeys.sweep`; tests
    /// give their own).
    private let sweepKeys: () -> Void
    /// The list as read is trusted to say which remotes exist: false when
    /// `servers.json` couldn't be read, now or at an earlier launch (a
    /// `servers.json.bad*` beside it), so no remote's folder or keys are
    /// removed: a pairing is never lost to a bad file.
    private(set) var mayPrune = true

    init(
        window: MainWindow, localEnv: [String: String]? = nil, data: URL = AppData.dir,
        makeRemote: (@MainActor (String, URL) -> RemoteTarget)? = nil,
        sweepKeys: @escaping () -> Void = MacKeys.sweep
    ) {
        self.window = window
        self.localEnv = localEnv
        listFile = data.appendingPathComponent("servers.json")
        remotesDir = data.appendingPathComponent("remotes", isDirectory: true)
        self.makeRemote = makeRemote ?? { id, dir in RemoteMode(id: id, dir: dir, deviceName: thisMacName()) }
        self.sweepKeys = sweepKeys
        switch ServerList.read(listFile) {
        case .missing:
            list = ServerList()
        case .ok(let l):
            list = l
        case .bad(let why):
            list = ServerList()
            let aside = ServerList.setAside(listFile)
            log.error(
                "servers.json can't be read (\(why, privacy: .public)); kept as \(aside?.lastPathComponent ?? "it was", privacy: .public), and no paired computer's files or keys are removed"
            )
        }
        let names = (try? FileManager.default.contentsOfDirectory(atPath: data.path)) ?? []
        if names.contains(where: { $0.hasPrefix("servers.json.bad") }) { mayPrune = false }
        shown = Target(key: list.chosen)
        super.init()
    }

    /// At launch: every paired computer's engine and page, then the chosen
    /// server in the window.
    func launch() {
        prune()
        for r in list.remotes { _ = remote(r.id) }
        show(shown)
    }

    /// A folder no listed remote owns (a pairing never finished) is
    /// removed, with its keys; nothing is when the list can't be trusted
    /// (`mayPrune`).
    func prune() {
        guard mayPrune else {
            log.error("a servers.json.bad is in the app's folder: no remote's folder or keys are removed until it is dealt with")
            return
        }
        let known = Set(list.remotes.map(\.id))
        for name in (try? FileManager.default.contentsOfDirectory(atPath: remotesDir.path)) ?? []
        where !known.contains(name) {
            try? FileManager.default.removeItem(at: remotesDir.appendingPathComponent(name))
        }
        // Keys whose remote's folder is gone (this one's, or a scratch
        // folder's: a demo's, a test's).
        sweepKeys()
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
        // One unpaired from its side stays so (no engine, no page) until
        // the user pairs again or removes it.
        if let info = list.remotes.first(where: { $0.id == id }), info.unpaired {
            r.showUnpaired(info.name, expired: info.expired)
        } else {
            r.start()
        }
        return r
    }

    /// The window's and menu's name for a server: a pairing in progress is
    /// "Pairing…", or the name of the computer it pairs again.
    func name(_ t: Target) -> String {
        if let p = pairing, t == .remote(p) {
            return replacing.flatMap { r in list.remotes.first { $0.id == r }?.name } ?? "Pairing…"
        }
        return list.name(t)
    }

    /// The user's choice in the Server menu: the one way a pairing left
    /// before it finished is dropped (a notification's click, or another
    /// remote going, keeps it, under "Pairing…").
    func choose(_ t: Target) {
        if let p = pairing, t != .remote(p) { dropPairing(p) }
        show(t)
    }

    /// A pairing left before it finished goes, its files with it.
    private func dropPairing(_ p: String) {
        pairing = nil
        replacing = nil
        remotes.removeValue(forKey: p)?.forget()
    }

    func show(_ t: Target) {
        shown = t
        if list.chosen != t.key, t == .local || list.remotes.contains(where: { $0.id == t.key }) {
            list.chosen = t.key
            list.save(listFile)
        }
        window.show(mode(t), server: name(t))
    }

    /// "Pair with Another Computer…": a new remote's page, which asks for
    /// the code (`code`: given at once, a test's launch argument).
    func pairNew(code: String? = nil) {
        if let p = pairing, replacing != nil { dropPairing(p) }
        if let p = pairing, let r = remotes[p] {
            show(.remote(p))
            if let code { r.scan(code) }
            return
        }
        startPairing(code: code)
    }

    /// The unpaired screen's "Pair again": a new pairing by code, under
    /// that computer's name; once paired it replaces the old entry, whose
    /// files, keys and data store go.
    func pairAgain(_ id: String) {
        guard list.remotes.contains(where: { $0.id == id && $0.unpaired }) else { return }
        if let p = pairing {
            if replacing == id, remotes[p] != nil { return show(.remote(p)) }
            dropPairing(p)
        }
        replacing = id
        startPairing(code: nil)
    }

    /// The unpaired screen's "Remove": it goes, as an unpaired one does.
    func remove(_ id: String) {
        guard list.remotes.contains(where: { $0.id == id && $0.unpaired }) else { return }
        if replacing == id, let p = pairing { dropPairing(p) }
        drop(id)
    }

    private func startPairing(code: String?) {
        let id = UUID().uuidString
        pairing = id
        let r = remote(id)
        show(.remote(id))
        if let code { r.scan(code) }
    }

    /// "Unpair …": the shown computer, after the user confirms.
    func unpairShown() {
        guard case .remote(let id) = shown, remotes[id] != nil else { return }
        let alert = NSAlert()
        alert.messageText = "Unpair \(list.name(shown))?"
        alert.informativeText = "This Mac forgets that computer and asks it to forget this Mac. If that computer is offline, revoke this Mac there too. To use it again, pair again."
        alert.addButton(withTitle: "Unpair")
        alert.addButton(withTitle: "Cancel")
        alert.beginSheetModal(for: window.window) { [weak self] resp in
            guard resp == .alertFirstButtonReturn else { return }
            MainActor.assumeIsolated { self?.unpairConfirmed(id) }
        }
    }

    /// The user confirmed Unpair: the computer is asked to forget this Mac,
    /// and it goes from the list (never kept as unpaired).
    func unpairConfirmed(_ id: String) {
        guard let r = remotes[id] else { return }
        leaving.insert(id)
        r.unpair()
        // The engine says `unpaired` once the computer answered (or at
        // once when it isn't reachable); a few seconds at most.
        DispatchQueue.main.asyncAfter(deadline: .now() + 8) { [weak self] in
            MainActor.assumeIsolated { self?.drop(id) }
        }
    }

    /// A remote goes: out of the list, its files with it.
    private func drop(_ id: String) {
        guard let r = remotes.removeValue(forKey: id) else { return }
        r.forget()
        leaving.remove(id)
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
        let gone = c.state == "revoked" || (c.state == "unpaired" && known.contains(r.id))
        if gone, listed != nil, leaving.contains(r.id) {
            // The user's Unpair: it goes.
            drop(r.id)
        } else if gone, let i = listed {
            // That computer revoked or unpaired this Mac from its side, or
            // the pairing expired (the engine has forgotten it): kept,
            // marked, until the user pairs again or removes it.
            known.remove(r.id)
            list.remotes[i].unpaired = true
            list.remotes[i].expired = c.expired
            list.save(listFile)
            r.showUnpaired(list.remotes[i].name, expired: c.expired)
        } else if c.paired, let host = c.host {
            known.insert(r.id)
            if let i = listed {
                if list.remotes[i].name != host {
                    list.remotes[i].name = host
                    list.save(listFile)
                }
            } else if pairing == r.id, let old = replacing,
                      let i = list.remotes.firstIndex(where: { $0.id == old })
            {
                // Paired again: in the old entry's place, which goes.
                pairing = nil
                replacing = nil
                remotes.removeValue(forKey: old)?.forget()
                list.remotes[i] = RemoteInfo(id: r.id, name: host)
                if shown == .remote(r.id) || list.chosen == old { list.chosen = r.id }
                list.save(listFile)
            } else {
                // Paired just now.
                list.remotes.append(RemoteInfo(id: r.id, name: host))
                if pairing == r.id {
                    pairing = nil
                    replacing = nil
                }
                if shown == .remote(r.id) { list.chosen = r.id }
                list.save(listFile)
            }
            if shown == .remote(r.id) { window.server = host }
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
        for r in list.remotes { add(r.unpaired ? "\(r.name) (unpaired)" : r.name, .remote(r.id)) }
        if let p = pairing { add("Pairing…", .remote(p)) }
        menu.addItem(.separator())
        let pair = NSMenuItem(title: "Pair with Another Computer…", action: #selector(pairItem), keyEquivalent: "")
        pair.target = self
        menu.addItem(pair)
        if case .remote(let id) = shown, list.remotes.contains(where: { $0.id == id && !$0.unpaired }) {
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
