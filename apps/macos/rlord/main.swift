// The Mac app (docs/working/mac-app.md): the desktop web page in a window
// of its own, for this Mac's rlord (local mode) or a paired computer's
// (remote mode), chosen in the Server menu (Servers.swift), with the
// Dock's badge and native notifications (Bridge.swift). AppKit's own life
// cycle, so the app owns its main menu and which keys it keeps.

import AppKit

@MainActor
final class AppDelegate: NSObject, NSApplicationDelegate {
    private var window: MainWindow?
    private var servers: Servers?
    /// `[mac] hotkey`: the window from any app (Hotkey.swift).
    private let hotkey = GlobalHotkey()

    /// Hosting unit tests: the window, but no look-up (a test must never
    /// run this Mac's own rlord).
    static var hostingUnitTests: Bool {
        ProcessInfo.processInfo.environment["XCTestConfigurationFilePath"] != nil
    }

    func applicationDidFinishLaunching(_ note: Notification) {
        let w = MainWindow()
        window = w
        let s = Servers(window: w)
        NSApp.mainMenu = MainMenu.make(servers: Self.hostingUnitTests ? nil : s)
        if !Self.hostingUnitTests {
            servers = s
            // A notification's click: the window, then that server's page
            // goes there.
            AppNative.shared.onOpen = { [weak self] route, server in
                self?.window?.bringForward()
                NSApp.activate()
                self?.servers?.open(route: route, server: server)
            }
            AppNative.shared.install()
            // The hotkey from launch, whichever server is shown (this Mac
            // may have no rlord to ask): the last one local mode's look-up
            // saw ("" stays off), else the default. Each look-up then says
            // what `[mac] hotkey` is, and is kept.
            let memory = HotkeyMemory()
            hotkey.configure(memory.load())
            installHotkey(w)
            s.onHotkey = { [weak self] text in
                memory.save(text)
                self?.hotkey.configure(text)
            }
            w.onPair = { [weak s] in s?.pairNew() }
            w.onPairAgain = { [weak s] t in if case .remote(let id) = t { s?.pairAgain(id) } }
            w.onRemove = { [weak s] t in if case .remote(let id) = t { s?.remove(id) } }
            s.launch()
            #if DEBUG
            // A pairing code as a launch argument (`-rlordQR RLORD1:…`):
            // the UI tests, debug builds only.
            if let qr = UserDefaults.standard.string(forKey: "rlordQR"), qr.hasPrefix("RLORD1:") {
                s.pairNew(code: qr)
            }
            #endif
        }
        w.bringForward()
        NSApp.activate()
    }

    /// The hotkey brings the window forward. It is held only while the
    /// window doesn't have the keyboard: in it, the key is the page's.
    private func installHotkey(_ w: MainWindow) {
        hotkey.onPress = { [weak self] in
            self?.window?.bringForward()
            NSApp.activate()
        }
        let rearm: @Sendable (Notification) -> Void = { [weak self] _ in
            MainActor.assumeIsolated { self?.rearmHotkey() }
        }
        let nc = NotificationCenter.default
        for name in [NSApplication.didBecomeActiveNotification, NSApplication.didResignActiveNotification] {
            nc.addObserver(forName: name, object: nil, queue: .main, using: rearm)
        }
        for name in [NSWindow.didBecomeKeyNotification, NSWindow.didResignKeyNotification] {
            nc.addObserver(forName: name, object: w.window, queue: .main, using: rearm)
        }
        rearmHotkey()
    }

    private func rearmHotkey() {
        let inWindow = NSApp.isActive && (window?.window.isKeyWindow ?? false)
        hotkey.arm(!inWindow)
    }

    /// Closing the window doesn't quit (Cmd-Q does).
    func applicationShouldTerminateAfterLastWindowClosed(_ app: NSApplication) -> Bool { false }

    /// The Dock icon brings the window back.
    func applicationShouldHandleReopen(_ app: NSApplication, hasVisibleWindows: Bool) -> Bool {
        if !hasVisibleWindows { window?.bringForward() }
        return true
    }

    func applicationWillTerminate(_ note: Notification) {
        // (Also clears the Dock's badge.)
        servers?.stopAll()
    }

    func applicationSupportsSecureRestorableState(_ app: NSApplication) -> Bool { true }
}

MainActor.assumeIsolated {
    let app = NSApplication.shared
    let delegate = AppDelegate()
    app.delegate = delegate
    app.setActivationPolicy(.regular)
    app.run()
}
