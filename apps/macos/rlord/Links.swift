// Links in the page open in the user's default browser (the user's call,
// docs/working/mac-app.md, "User's calls"). The shell hands the URL to
// the OS (`NSWorkspace`); it fetches nothing itself, and the web view's own
// navigation stays locked to its page.

import AppKit
import WebKit

enum Links {
    /// The page's `isWebLink` rule (`desktop/look.ts`): http and https
    /// only. Anything else (`file:`, `javascript:`, `mailto:`, the app's
    /// own scheme) stays shut.
    static func isWebLink(_ url: URL?) -> Bool {
        guard let scheme = url?.scheme?.lowercased() else { return false }
        return scheme == "http" || scheme == "https"
    }

    /// Whether a navigation the web view won't make is a link the user
    /// opened: a new window (`window.open`, `target="_blank"`) or a click
    /// on a link. A script moving the page (`location.href = …`) is
    /// refused, not sent to the browser.
    static func isOpened(_ action: WKNavigationAction) -> Bool {
        action.targetFrame == nil || action.navigationType == .linkActivated
    }

    /// The OS's default browser.
    @MainActor static func openInBrowser(_ url: URL) {
        NSWorkspace.shared.open(url)
    }
}
