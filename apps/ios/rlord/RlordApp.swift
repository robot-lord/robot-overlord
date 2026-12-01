// rlord's phone app: a thin SwiftUI shell around the phone page and the
// Rust device engine (crates/e2e-client through crates/e2e-ffi). See
// "The phone app" in docs/architecture.md.

import BackgroundTasks
import SwiftUI

@main
struct RlordApp: App {
    // One shell for the process: a background launch for the OS's refresh
    // runs the same engine the window would.
    @StateObject private var shell = Shell.shared
    @Environment(\.scenePhase) private var phase

    var body: some Scene {
        WindowGroup {
            RootView(shell: shell)
                .onChange(of: phase, initial: true) { _, now in shell.phase(now) }
        }
        .backgroundTask(.appRefresh(refreshTask)) {
            await Shell.shared.backgroundRefresh()
        }
    }
}

enum BackgroundRefresh {
    /// Ask the OS for a refresh; when it grants one is its choice.
    static func schedule() {
        let request = BGAppRefreshTaskRequest(identifier: refreshTask)
        request.earliestBeginDate = Date(timeIntervalSinceNow: 15 * 60)
        try? BGTaskScheduler.shared.submit(request)
    }
}

struct RootView: View {
    @ObservedObject var shell: Shell

    var body: some View {
        ZStack {
            Color("PageBackground").ignoresSafeArea()
            if let error = shell.startError {
                Message(title: "rlord can't start", text: error)
            } else {
                PageView(controller: shell.web)
                    .ignoresSafeArea()
            }
            if shell.locked || shell.covered {
                Cover(shell: shell)
            }
        }
        .sheet(isPresented: $shell.scanning) {
            ScannerSheet(onCode: { shell.scanned($0) }, onCancel: { shell.scanning = false })
                .preferredColorScheme(Look.debugScheme)
        }
        .tint(Color("AccentColor"))
        .preferredColorScheme(Look.debugScheme)
    }
}

/// The page's look in the shell's own views (phone.css's tokens).
enum Look {
    /// `--t-title`: 17 pt semibold.
    static let title = Font.system(size: 17, weight: .semibold)
    /// `--t-sub`: 14 pt.
    static let sub = Font.system(size: 14)

    /// Screenshots: `-rlordAppearance dark|light` (debug builds), as the
    /// web view takes it.
    static var debugScheme: ColorScheme? {
        #if DEBUG
        switch UserDefaults.standard.string(forKey: "rlordAppearance") {
        case "dark": return .dark
        case "light": return .light
        default: return nil
        }
        #else
        return nil
        #endif
    }
}

/// The page's main button: filled violet, 50 high, radius 12.
struct FilledButtonStyle: ButtonStyle {
    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .font(.system(size: 17, weight: .semibold))
            .foregroundStyle(.white)
            .frame(maxWidth: 320, minHeight: 50)
            .background(
                Color("AccentSolid").opacity(configuration.isPressed ? 0.85 : 1),
                in: RoundedRectangle(cornerRadius: 12)
            )
    }
}

/// Covers the page while the app is locked or out of front (also in the
/// app switcher).
struct Cover: View {
    @ObservedObject var shell: Shell

    var body: some View {
        ZStack {
            Color("PageBackground").ignoresSafeArea()
            VStack(spacing: 16) {
                Image("Robot")
                    .resizable()
                    .frame(width: 72, height: 72)
                    .clipShape(RoundedRectangle(cornerRadius: 16))
                    .shadow(color: .black.opacity(0.25), radius: 14, y: 8)
                    .accessibilityHidden(true)
                if shell.locked {
                    Text("rlord is locked").font(Look.title)
                }
                if shell.needsPasscode {
                    Text("Set a passcode on this phone to use rlord: the app locks itself with it.")
                        .font(Look.sub)
                        .foregroundStyle(.secondary)
                        .multilineTextAlignment(.center)
                        .frame(maxWidth: 280)
                }
                if shell.locked {
                    Button("Unlock") { shell.unlock() }
                        .buttonStyle(FilledButtonStyle())
                        .padding(.horizontal, 16)
                        .padding(.top, 8)
                        .accessibilityIdentifier("unlock")
                }
            }
            .padding(.bottom, 64)
        }
    }
}

struct Message: View {
    let title: String
    let text: String

    var body: some View {
        VStack(spacing: 12) {
            Text(title).font(Look.title)
            Text(text).font(Look.sub).foregroundStyle(.secondary).multilineTextAlignment(.center)
        }
        .padding()
    }
}
