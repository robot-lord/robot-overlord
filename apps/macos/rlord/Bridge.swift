// The shell's bridge to the page (`rlordShell`; the page's side is
// crates/web/ui/src/desktop/shell.ts), and the native pieces it drives:
// the Dock's badge, notifications, the clipboard
// (docs/working/mac-app.md, "Native integration"). The page decides what
// and when; the shell only does what the OS gives no web page. The bridge
// is the whole boundary between the page and native code: no files, no
// processes, nothing about the engine.

import AppKit
import UserNotifications

/// Page to shell. Anything else (an engine message, a later round's) is
/// dropped.
enum ShellMessage: Equatable {
    /// A fresh link: the token was refused, or the plugin has been gone a while.
    case reauth
    /// The platform, the keys, the notification permission (answered).
    case settings
    /// Ask the OS for notifications (on the user's click; answered as `settings`).
    case askNotify
    /// The Dock's count.
    case badge(Int)
    case notify(PageNotice)
    /// The agent's own copy (OSC 52).
    case copy(String)

    /// Longest a notification's words or a copy may be (a page bug, not a user's text).
    static let maxTitle = 200
    static let maxBody = 1000
    static let maxCopy = 1 << 20

    static func parse(_ text: String) -> ShellMessage? {
        guard let data = text.data(using: .utf8),
              let obj = try? JSONSerialization.jsonObject(with: data) as? [String: Any]
        else { return nil }
        switch obj["type"] as? String {
        case "reauth": return .reauth
        case "settings": return .settings
        case "notify.ask": return .askNotify
        case "badge":
            guard let n = obj["count"] as? Int, n >= 0 else { return nil }
            return .badge(min(n, 99_999))
        case "notify":
            guard let id = obj["id"] as? String, !id.isEmpty, id.count <= 200,
                  let title = obj["title"] as? String, let body = obj["body"] as? String,
                  let route = obj["route"] as? String, PageNotice.isRoute(route)
            else { return nil }
            return .notify(PageNotice(
                id: id, title: String(title.prefix(maxTitle)), body: String(body.prefix(maxBody)),
                route: route))
        case "copy":
            guard let text = obj["text"] as? String, text.utf8.count <= maxCopy else { return nil }
            return .copy(text)
        default: return nil
        }
    }
}

/// A notification the page asked for.
struct PageNotice: Equatable {
    /// The session's id: a newer notice for it replaces the older.
    var id: String
    var title: String
    var body: String
    /// Where its click goes: the page's own route (`#/s/<id>`, `#/overlord`).
    var route: String

    /// The identifier the OS keeps it under.
    var identifier: String { "rlord-\(id)" }

    /// A page route, and nothing else (a click hands it back to the page).
    static func isRoute(_ s: String) -> Bool {
        s.count <= 300 && s.hasPrefix("#/") && !s.contains(where: { $0.isNewline })
    }
}

/// The OS's notification permission, as a browser names it.
enum NotifyState: String, Equatable {
    case granted, denied
    case notAsked = "default"

    init(_ status: UNAuthorizationStatus) {
        switch status {
        case .authorized, .provisional, .ephemeral: self = .granted
        case .denied: self = .denied
        case .notDetermined: self = .notAsked
        @unknown default: self = .denied
        }
    }
}

/// The answer to `settings` and `notify.ask`.
func settingsAnswer(_ state: NotifyState) -> [String: Any] {
    ["platform": "macos", "keys": "all", "notify": state.rawValue]
}

/// The Dock's label for a count: nothing at zero.
func badgeLabel(_ count: Int) -> String? {
    count > 0 ? String(count) : nil
}

/// What the bridge does natively. The app's is `AppNative.shared`; tests
/// give their own.
@MainActor
protocol Native: AnyObject {
    func badge(_ count: Int)
    func notify(_ notice: PageNotice)
    func notifyState() async -> NotifyState
    /// Ask the user (the OS's prompt, the first time).
    func askToNotify() async -> NotifyState
    func copy(_ text: String)
}

/// The Dock, the notification centre and the pasteboard.
@MainActor
final class AppNative: NSObject, Native, UNUserNotificationCenterDelegate {
    static let shared = AppNative()

    /// A notification's click: the route to open (the app brings the window
    /// forward and hands it to the page).
    var onOpen: ((String) -> Void)?

    private var center: UNUserNotificationCenter { UNUserNotificationCenter.current() }

    /// Become the notification centre's delegate (at launch, so a click
    /// that launched the app is heard).
    func install() {
        center.delegate = self
    }

    func badge(_ count: Int) {
        NSApp.dockTile.badgeLabel = badgeLabel(count)
    }

    func notify(_ n: PageNotice) {
        let content = UNMutableNotificationContent()
        content.title = n.title
        content.body = n.body
        content.sound = .default
        content.userInfo = ["route": n.route]
        center.add(UNNotificationRequest(identifier: n.identifier, content: content, trigger: nil))
    }

    func notifyState() async -> NotifyState {
        NotifyState(await center.notificationSettings().authorizationStatus)
    }

    func askToNotify() async -> NotifyState {
        _ = try? await center.requestAuthorization(options: [.alert, .sound])
        return await notifyState()
    }

    func copy(_ text: String) {
        let pb = NSPasteboard.general
        pb.clearContents()
        pb.setString(text, forType: .string)
    }

    // MARK: UNUserNotificationCenterDelegate

    /// Shown even with the app in front: the page only asks while it is
    /// away (the window closed or behind another).
    nonisolated func userNotificationCenter(
        _ center: UNUserNotificationCenter, willPresent notification: UNNotification
    ) async -> UNNotificationPresentationOptions {
        [.banner, .list, .sound]
    }

    nonisolated func userNotificationCenter(
        _ center: UNUserNotificationCenter, didReceive response: UNNotificationResponse
    ) async {
        guard response.actionIdentifier == UNNotificationDefaultActionIdentifier,
              let route = response.notification.request.content.userInfo["route"] as? String,
              PageNotice.isRoute(route)
        else { return }
        await MainActor.run { self.onOpen?(route) }
    }
}
