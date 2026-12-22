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

    /// The identifier the OS keeps it under (per server: two computers may
    /// have a session of the same id).
    func identifier(server: String) -> String {
        server == Target.local.key ? "rlord-\(id)" : "rlord-\(server)-\(id)"
    }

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

/// The bridge's version, in the `settings` answer. The local page comes
/// from the plugin and updates with rlord; the app updates apart from it.
/// Raise this when the bridge gains a message, so a page that relies on
/// it (its `SHELL_BRIDGE_MIN`, `desktop/shell.ts`) can ask for a newer app.
let bridgeVersion = 1

/// The answer to `settings` and `notify.ask`.
func settingsAnswer(_ state: NotifyState) -> [String: Any] {
    ["platform": "macos", "keys": "all", "notify": state.rawValue, "bridge": bridgeVersion]
}

/// What the Dock counts: every server's.
func badgeSum(_ counts: [String: Int]) -> Int {
    min(counts.values.reduce(0) { $0 + max(0, $1) }, 99_999)
}

/// One server's bridge to the app's natives.
@MainActor
final class ServerNative: Native {
    let server: String
    let app: AppNative

    init(server: String, app: AppNative) {
        self.server = server
        self.app = app
    }

    func badge(_ count: Int) { app.badge(count, server: server) }
    func notify(_ notice: PageNotice) { app.notify(notice, server: server) }
    func notifyState() async -> NotifyState { await app.notifyState() }
    func askToNotify() async -> NotifyState { await app.askToNotify() }
    func copy(_ text: String) { app.copy(text) }
}

/// The answer to a shell message both pages send (`rlordShell`); nil for
/// those with no answer. `reauth` is the caller's (local mode only).
@MainActor
func serveShell(_ m: ShellMessage, native: Native) async -> Any? {
    switch m {
    case .settings: return settingsAnswer(await native.notifyState())
    case .askNotify: return settingsAnswer(await native.askToNotify())
    case .badge(let n): native.badge(n)
    case .notify(let n): native.notify(n)
    case .copy(let t): native.copy(t)
    case .reauth: break
    }
    return nil
}

/// The Dock's label for a count: nothing at zero.
func badgeLabel(_ count: Int) -> String? {
    count > 0 ? String(count) : nil
}

/// What the bridge does natively, for one server's page. The app's are
/// `AppNative.shared.native(for:)`; tests give their own.
@MainActor
protocol Native: AnyObject {
    func badge(_ count: Int)
    func notify(_ notice: PageNotice)
    func notifyState() async -> NotifyState
    /// Ask the user (the OS's prompt, the first time).
    func askToNotify() async -> NotifyState
    func copy(_ text: String)
}

/// The Dock, the notification centre and the pasteboard, for every
/// server's page: the Dock shows what needs you on all of them, and a
/// notification's click goes back to the server it came from.
@MainActor
final class AppNative: NSObject, UNUserNotificationCenterDelegate {
    static let shared = AppNative()

    /// A notification's click: the server and the route to open (the app
    /// shows that server, brings the window forward and hands the route to
    /// the page).
    var onOpen: ((_ route: String, _ server: String) -> Void)?

    /// Each server's count (its page's `badge`).
    private var counts: [String: Int] = [:]

    /// The bridge for one server's page (`server`: its `Target.key`).
    func native(for server: String) -> Native { ServerNative(server: server, app: self) }

    private var center: UNUserNotificationCenter { UNUserNotificationCenter.current() }

    /// Become the notification centre's delegate (at launch, so a click
    /// that launched the app is heard).
    func install() {
        center.delegate = self
    }

    /// One server's count; the Dock shows the sum.
    func badge(_ count: Int, server: String) {
        counts[server] = count > 0 ? count : nil
        NSApp.dockTile.badgeLabel = badgeLabel(badgeSum(counts))
    }

    func notify(_ n: PageNotice, server: String) {
        let content = UNMutableNotificationContent()
        content.title = n.title
        content.body = n.body
        content.sound = .default
        content.userInfo = ["route": n.route, "server": server]
        center.add(UNNotificationRequest(
            identifier: n.identifier(server: server), content: content, trigger: nil))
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
        let info = response.notification.request.content.userInfo
        guard response.actionIdentifier == UNNotificationDefaultActionIdentifier,
              let route = info["route"] as? String, PageNotice.isRoute(route)
        else { return }
        let server = info["server"] as? String ?? Target.local.key
        await MainActor.run { self.onOpen?(route, server) }
    }
}
