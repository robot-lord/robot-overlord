// The Mac app (docs/working/mac-app.md): the desktop web page in a window
// of its own, for this Mac's rlord (local mode), with the Dock's badge and
// native notifications (Bridge.swift). AppKit's own life cycle, so the app
// owns its main menu and which keys it keeps.

import AppKit

@MainActor
final class AppDelegate: NSObject, NSApplicationDelegate {
    private var window: MainWindow?
    private var mode: TargetMode?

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
            let m = LocalMode()
            mode = m
            w.show(m)
            m.start()
        }
        w.bringForward()
        NSApp.activate()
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
