// The bundled page's serving, shared by the phone app and the Mac app
// (docs/working/mac-app.md, "A native macOS target"): the page comes from
// the app bundle through a scheme handler (`rlord-app://page/`), every
// response carries the CSP, and a content rule list blocks every URL off
// that scheme. No URL to load is named here: the page has no network path,
// and the engine's relay link is the app's only one.

import Foundation
import WebKit

/// The page's origin. The bridge accepts messages from it only.
let pageScheme = "rlord-app"
let pageHost = "page"

/// The policy on every file (and as a `<meta>` in app.html).
let pagePolicy =
    "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self' data:; "
    + "font-src 'self'; connect-src 'none'; base-uri 'none'; form-action 'none'; "
    + "frame-ancestors 'none'; require-trusted-types-for 'script'; trusted-types 'none'"

/// The page's files, from the manifest `cargo xtask web build --app`
/// writes beside them. Anything not listed is 404.
struct PageAssets {
    let root: URL
    let types: [String: String]
    let entry: String

    static func load(bundle: Bundle = .main) -> PageAssets? {
        guard let root = bundle.resourceURL?.appendingPathComponent("page"),
              let data = try? Data(contentsOf: root.appendingPathComponent("manifest.json"))
        else { return nil }
        return parse(root: root, manifest: data)
    }

    /// The manifest `cargo xtask web build --app` writes:
    /// `{"index": "/index.html", "csp": "…", "files": [{"path": "/assets/a.js",
    /// "type": "text/javascript; charset=utf-8", "bytes": 76407}, …]}`.
    static func parse(root: URL, manifest: Data) -> PageAssets? {
        guard let obj = try? JSONSerialization.jsonObject(with: manifest) as? [String: Any],
              let files = obj["files"] as? [[String: Any]]
        else { return nil }
        var types: [String: String] = [:]
        for f in files {
            guard let path = (f["path"] as? String).flatMap(relative), let type = f["type"] as? String
            else { return nil }
            types[path] = type
        }
        guard let entry = (obj["index"] as? String ?? "/index.html").flatMap(relative),
              types[entry] != nil
        else { return nil }
        return PageAssets(root: root, types: types, entry: entry)
    }

    /// `/assets/a.js` as `assets/a.js`; nil for anything that could leave
    /// the page's folder.
    static func relative(_ path: String) -> String? {
        guard path.hasPrefix("/"), !path.hasPrefix("//") else { return nil }
        let rel = String(path.dropFirst())
        guard !rel.isEmpty, !rel.split(separator: "/").contains(where: { $0 == ".." || $0 == "." })
        else { return nil }
        return rel
    }

    /// The file and its type for a request path, or nil (404).
    func lookup(_ urlPath: String) -> (URL, String)? {
        var path = urlPath
        while path.hasPrefix("/") { path.removeFirst() }
        if path.isEmpty { path = entry }
        guard let type = types[path] else { return nil }
        return (root.appendingPathComponent(path), type)
    }
}

/// Serves the bundled page with its headers.
final class PageSchemeHandler: NSObject, WKURLSchemeHandler {
    let assets: PageAssets?

    init(assets: PageAssets?) { self.assets = assets }

    static func headers(type: String) -> [String: String] {
        [
            "Content-Type": type,
            "Content-Security-Policy": pagePolicy,
            "X-Content-Type-Options": "nosniff",
            "Referrer-Policy": "no-referrer",
            "Cache-Control": "no-store",
        ]
    }

    func webView(_ webView: WKWebView, start task: WKURLSchemeTask) {
        guard let url = task.request.url else { return }
        guard url.scheme == pageScheme, url.host == pageHost,
              let (file, type) = assets?.lookup(url.path),
              let data = try? Data(contentsOf: file)
        else {
            task.didReceive(HTTPURLResponse(
                url: url, statusCode: 404, httpVersion: "HTTP/1.1",
                headerFields: Self.headers(type: "text/plain"))!)
            task.didFinish()
            return
        }
        task.didReceive(HTTPURLResponse(
            url: url, statusCode: 200, httpVersion: "HTTP/1.1",
            headerFields: Self.headers(type: type))!)
        task.didReceive(data)
        task.didFinish()
    }

    func webView(_ webView: WKWebView, stop task: WKURLSchemeTask) {}
}

/// Blocks every load that isn't the page's own scheme.
let contentRules = """
[{"trigger":{"url-filter":".*"},"action":{"type":"block"}},
 {"trigger":{"url-filter":"^rlord-app://page/"},"action":{"type":"ignore-previous-rules"}}]
"""

/// Whether two URLs name the same document (they differ in the fragment
/// at most).
func sameDocument(_ a: URL, _ b: URL) -> Bool {
    var x = URLComponents(url: a, resolvingAgainstBaseURL: false)
    var y = URLComponents(url: b, resolvingAgainstBaseURL: false)
    x?.fragment = nil
    y?.fragment = nil
    return x != nil && x == y
}
