// Finding and running the `rlord` CLI. The shell asks the CLI and never
// reads rlord's files: `rlord web url` knows the data dir, the port and
// the token's format, and starts the plugin (docs/working/mac-app.md,
// "Local mode: finding the plugin and the token"). Running a subprocess is
// not network code; the app isn't sandboxed (it couldn't run `rlord` if it
// were).

import Foundation

/// Where `rlord` is.
enum RlordLocator {
    /// The user's choice (the "Choose…" button), in UserDefaults.
    static let pathKey = "rlordPath"

    /// The usual places, in order (`~` is the user's home).
    static let places = [
        "/opt/homebrew/bin/rlord", "/usr/local/bin/rlord", "~/.local/bin/rlord", "~/.cargo/bin/rlord",
    ]

    enum Found: Equatable {
        case path(String)
        /// Not found; what was tried.
        case none(tried: [String])
    }

    /// `RLORD_BIN` (tests, development: used alone, nothing else is
    /// tried, so a test never reaches this Mac's own rlord), else the
    /// user's choice, else the usual places. The login shell's `command -v`
    /// is `findInLoginShell`, tried by the caller after this.
    static func find(
        env: [String: String], chosen: String?, home: String,
        isExecutable: (String) -> Bool
    ) -> Found {
        if let bin = env["RLORD_BIN"], !bin.isEmpty {
            return isExecutable(bin) ? .path(bin) : .none(tried: [bin])
        }
        var tried: [String] = []
        let candidates = (chosen.map { [$0] } ?? []) + places
        for c in candidates {
            let p = c.hasPrefix("~/") ? home + c.dropFirst(1) : c
            tried.append(p)
            if isExecutable(p) { return .path(p) }
        }
        return .none(tried: tried)
    }

    /// Whether the login shell may be asked: not when `RLORD_BIN` pins the
    /// binary, nor under `RLORD_NO_LOGIN_SHELL=1` (tests, the demo).
    static func mayAskLoginShell(env: [String: String]) -> Bool {
        (env["RLORD_BIN"] ?? "").isEmpty && env["RLORD_NO_LOGIN_SHELL"] != "1"
    }

    /// `$SHELL -l -c 'command -v rlord'`: the path, if it is one.
    static func findInLoginShell(env: [String: String]) async -> String? {
        let shell = env["SHELL"].flatMap { $0.isEmpty ? nil : $0 } ?? "/bin/zsh"
        let r = await Rlord.run(shell, ["-l", "-c", "command -v rlord"], timeout: 10)
        let p = r.stdout.split(separator: "\n").last.map {
            $0.trimmingCharacters(in: .whitespaces)
        }
        guard r.status == 0, let p, p.hasPrefix("/"),
              FileManager.default.isExecutableFile(atPath: p)
        else { return nil }
        return p
    }

    /// The whole look-up: `env` (this process's by default) and the
    /// user's choice.
    static func locate(env: [String: String] = ProcessInfo.processInfo.environment) async -> Found {
        let found = find(
            env: env, chosen: UserDefaults.standard.string(forKey: pathKey),
            home: NSHomeDirectory(), isExecutable: FileManager.default.isExecutableFile(atPath:))
        if case .none(let tried) = found, mayAskLoginShell(env: env) {
            if let p = await findInLoginShell(env: env) { return .path(p) }
            return .none(tried: tried + ["the login shell's `command -v rlord`"])
        }
        return found
    }
}

/// One run of a program: its exit status and output.
struct RunResult: Equatable {
    var status: Int32
    var stdout: String
    var stderr: String
}

enum Rlord {
    /// The install line the "no rlord" screen shows.
    static let installLine = "brew install robot-lord/tap/rlord"

    /// Run `exe args…` off the main thread with this app's environment;
    /// killed after `timeout` seconds (status -1 then). Never logged: the
    /// output may carry the page's token. `env`: the environment to run
    /// it with in place of this app's (the tests' demo).
    static func run(
        _ exe: String, _ args: [String], timeout: TimeInterval, env: [String: String]? = nil
    ) async -> RunResult {
        await withCheckedContinuation { (k: CheckedContinuation<RunResult, Never>) in
            DispatchQueue.global(qos: .userInitiated).async {
                k.resume(returning: runBlocking(exe, args, timeout: timeout, env: env))
            }
        }
    }

    private static func runBlocking(
        _ exe: String, _ args: [String], timeout: TimeInterval, env: [String: String]?
    ) -> RunResult {
        let p = Process()
        if let env { p.environment = env }
        p.executableURL = URL(fileURLWithPath: exe)
        p.arguments = args
        p.standardInput = FileHandle.nullDevice
        let out = Pipe()
        let err = Pipe()
        p.standardOutput = out
        p.standardError = err
        do {
            try p.run()
        } catch {
            return RunResult(status: -1, stdout: "", stderr: "couldn't run \(exe): \(error.localizedDescription)")
        }
        // Read both pipes while it runs (a full pipe would stall it).
        var outData = Data()
        var errData = Data()
        let group = DispatchGroup()
        group.enter()
        DispatchQueue.global().async {
            outData = out.fileHandleForReading.readDataToEndOfFile()
            group.leave()
        }
        group.enter()
        DispatchQueue.global().async {
            errData = err.fileHandleForReading.readDataToEndOfFile()
            group.leave()
        }
        let killed = NSLock()
        var timedOut = false
        let killer = DispatchWorkItem {
            killed.lock()
            defer { killed.unlock() }
            if p.isRunning {
                timedOut = true
                p.terminate()
            }
        }
        DispatchQueue.global().asyncAfter(deadline: .now() + timeout, execute: killer)
        p.waitUntilExit()
        killer.cancel()
        group.wait()
        killed.lock()
        defer { killed.unlock() }
        return RunResult(
            status: timedOut ? -1 : p.terminationStatus,
            stdout: String(decoding: outData, as: UTF8.self),
            stderr: String(decoding: errData, as: UTF8.self))
    }

    /// `rlord web url --json`, parsed. It starts the daemon and the plugin
    /// if needed, so it may take a while.
    static func webURL(_ rlord: String, env: [String: String]? = nil) async -> WebURLAnswer {
        let r = await run(rlord, ["web", "url", "--json"], timeout: 60, env: env)
        return WebURLAnswer.parse(status: r.status, stdout: r.stdout, stderr: r.stderr)
    }
}
