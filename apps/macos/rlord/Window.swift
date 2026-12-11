// The one window: the target's page, or the shell's own screen for what
// is in the way. Closing it (the red button, Cmd-W) hides it; the app
// keeps running until Cmd-Q, and the Dock icon brings it back.

import AppKit
import SwiftUI
import WebKit

@MainActor
final class MainWindow: NSObject, NSWindowDelegate {
    let window: NSWindow
    private let container = NSView()
    private var mode: TargetMode?
    private var shown: NSView?
    private var titleWatch: NSKeyValueObservation?
    /// What the Server menu chose, under the title: "This Mac" or the
    /// computer's name.
    var server: String = "" {
        didSet { window.subtitle = server }
    }
    /// The screens' "Pair with another computer…" (Servers.swift).
    var onPair: (() -> Void)?
    /// The unpaired screen's "Pair again" and "Remove", for its server.
    var onPairAgain: ((Target) -> Void)?
    var onRemove: ((Target) -> Void)?

    override init() {
        window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 1200, height: 800),
            styleMask: [.titled, .closable, .miniaturizable, .resizable],
            backing: .buffered, defer: false)
        super.init()
        window.title = "rlord"
        window.isReleasedWhenClosed = false
        window.minSize = NSSize(width: 640, height: 420)
        window.contentView = container
        window.delegate = self
        window.center()
        window.setFrameAutosaveName("rlord.main")
        window.tabbingMode = .disallowed
    }

    func show(_ mode: TargetMode, server: String = "") {
        self.server = server
        if self.mode !== mode { self.mode?.onChange = nil }
        self.mode = mode
        mode.onChange = { [weak self] in self?.refresh() }
        refresh()
    }

    func bringForward() {
        window.makeKeyAndOrderFront(nil)
    }

    private func refresh() {
        guard let mode else { return }
        let view: NSView
        if mode.screen == .page, let web = mode.webView {
            view = web
            titleWatch = web.observe(\.title, options: [.initial, .new]) { [weak self] w, _ in
                MainActor.assumeIsolated {
                    let t = w.title ?? ""
                    self?.window.title = t.isEmpty ? "rlord" : t
                }
            }
        } else {
            titleWatch = nil
            window.title = "rlord"
            view = NSHostingView(rootView: ScreenView(screen: mode.screen, actions: actions(mode)))
        }
        guard view !== shown else { return }
        shown?.removeFromSuperview()
        view.frame = container.bounds
        view.autoresizingMask = [.width, .height]
        container.addSubview(view)
        shown = view
        if view is WKWebView { window.makeFirstResponder(view) }
    }

    private func actions(_ mode: TargetMode) -> ScreenActions {
        ScreenActions(
            retry: { mode.retry() },
            choose: { [weak self] in self?.chooseRlord(mode) },
            installPlugin: { (mode as? LocalMode)?.installPlugin() },
            pair: { [weak self] in self?.onPair?() },
            pairAgain: { [weak self] in self?.onPairAgain?(mode.target) },
            remove: { [weak self] in self?.onRemove?(mode.target) })
    }

    private func chooseRlord(_ mode: TargetMode) {
        let panel = NSOpenPanel()
        panel.title = "Choose rlord"
        panel.message = "Choose the rlord program (often /opt/homebrew/bin/rlord)."
        panel.canChooseFiles = true
        panel.canChooseDirectories = false
        panel.allowsMultipleSelection = false
        panel.treatsFilePackagesAsDirectories = true
        panel.beginSheetModal(for: window) { r in
            guard r == .OK, let url = panel.url else { return }
            MainActor.assumeIsolated { (mode as? LocalMode)?.choose(url.path) }
        }
    }
}

struct ScreenActions {
    var retry: () -> Void
    var choose: () -> Void
    var installPlugin: () -> Void
    var pair: () -> Void
    var pairAgain: () -> Void
    var remove: () -> Void
}

/// The shell's own screens: what's wrong, and the one step that fixes it.
struct ScreenView: View {
    let screen: Screen
    let actions: ScreenActions

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            content
        }
        .padding(40)
        .frame(maxWidth: 560)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }

    @ViewBuilder private var content: some View {
        switch screen {
        case .looking, .page:
            HStack(spacing: 10) {
                ProgressView().controlSize(.small)
                Text("Starting rlord's page…").accessibilityIdentifier("screen.looking")
            }
        case .noRlord(let tried):
            title("Install rlord")
            Text("The app shows rlord's page from this Mac, and couldn't find the rlord program.")
            command(Rlord.installLine)
            Text("Installed somewhere else? Choose it.").foregroundStyle(.secondary)
            HStack {
                Button("Choose…", action: actions.choose).accessibilityIdentifier("screen.choose")
                Button("Try again", action: actions.retry).accessibilityIdentifier("screen.retry")
            }
            Text("Or use rlord on another computer from this Mac.").foregroundStyle(.secondary)
            Button("Pair with another computer…", action: actions.pair)
                .accessibilityIdentifier("screen.pair")
            detail("Looked in:\n" + tried.joined(separator: "\n"))
        case .noPlugin(let why):
            title("Install the web plugin")
            Text("rlord's page comes from its web plugin, which isn't installed: \(why)")
            Text("The button runs `rlord web install --yes`, which downloads the plugin for your rlord and checks it.")
                .foregroundStyle(.secondary)
            HStack {
                Button("Install the web plugin", action: actions.installPlugin)
                    .accessibilityIdentifier("screen.install")
                Button("Try again", action: actions.retry).accessibilityIdentifier("screen.retry")
            }
        case .installing(let out):
            title("Installing the web plugin…")
            ProgressView().controlSize(.small)
            if !out.isEmpty { detail(out) }
        case .unpaired(let name, let expired):
            Text(expired ? "\(name): this Mac's pairing expired." : "\(name) no longer accepts this Mac.")
                .accessibilityIdentifier("screen.unpaired")
            HStack {
                Button("Pair again", action: actions.pairAgain).accessibilityIdentifier("screen.pairAgain")
                Button("Remove", action: actions.remove).accessibilityIdentifier("screen.remove")
            }
        case .failed(let why, let status):
            title("rlord's page isn't available")
            Text(why).textSelection(.enabled).accessibilityIdentifier("screen.why")
            Button("Try again", action: actions.retry).accessibilityIdentifier("screen.retry")
            if !status.isEmpty { detail("rlord web status:\n" + status) }
        }
    }

    private func title(_ s: String) -> some View {
        Text(s).font(.title2.bold()).accessibilityIdentifier("screen.title")
    }

    private func command(_ s: String) -> some View {
        HStack {
            Text(s).font(.system(.body, design: .monospaced)).textSelection(.enabled)
                .accessibilityIdentifier("screen.command")
            Button("Copy") {
                NSPasteboard.general.clearContents()
                NSPasteboard.general.setString(s, forType: .string)
            }
        }
        .padding(10)
        .background(RoundedRectangle(cornerRadius: 6).fill(Color(nsColor: .textBackgroundColor)))
    }

    private func detail(_ s: String) -> some View {
        ScrollView {
            Text(s).font(.system(.caption, design: .monospaced)).foregroundStyle(.secondary)
                .textSelection(.enabled).frame(maxWidth: .infinity, alignment: .leading)
        }
        .frame(maxHeight: 200)
    }
}
