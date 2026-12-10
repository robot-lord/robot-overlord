// The Mac app (docs/working/mac-app.md): the desktop web page in a window
// of its own, for this Mac's rlord (local mode), with the Dock's badge and
// native notifications (Bridge.swift). AppKit's own life cycle, so the app
// owns its main menu and which keys it keeps.

import AppKit

@MainActor
final class AppDelegate: NSObject, NSApplicationDelegate {
    private var window: MainWindow?
    private var mode: TargetMode?
    /// `[mac] hotkey`: the window from any app (Hotkey.swift).
    private let hotkey = GlobalHotkey()

    /// Hosting unit tests: the window, but no look-up (a test must never
    /// run this Mac's own rlord).
    static var hostingUnitTests: Bool {
        ProcessInfo.processInfo.environment["XCTestConfigurationFilePath"] != nil
    }

    func applicationDidFinishLaunching(_ note: Notification) {
        NSApp.mainMenu = MainMenu.make()
        let w = MainWindow()
        window = w
        if !Self.hostingUnitTests {
            // A notification's click: the window, then the page goes there.
            AppNative.shared.onOpen = { [weak self] route in
                self?.window?.bringForward()
                NSApp.activate()
                self?.mode?.open(route: route)
            }
            AppNative.shared.install()
            installHotkey(w)
            let m = LocalMode()
            m.onHotkey = { [weak self] text in self?.hotkey.configure(text) }
            mode = m
            w.show(m)
            m.start()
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
        mode?.stop()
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
