// The global hotkey (the user's call 14 in docs/working/mac-app.md): one
// key, anywhere in macOS, that brings the app's window forward. Set in
// rlord's config (`[mac] hotkey`, default `ctrl+opt+o`, "" = none), which
// the app learns from `rlord web url --json`: the app reads no config file.
// A Carbon hot key (`RegisterEventHotKey`): it needs no Accessibility or
// Input Monitoring permission, unlike an event monitor. It is held only
// while another app (or no window of this one) has the keyboard, so in
// the app's own window the key still reaches the page and the terminal.

import AppKit
import Carbon.HIToolbox
import os

/// A hotkey as Carbon takes it.
struct HotkeySpec: Equatable {
    var keyCode: UInt32
    /// Carbon's modifier bits (`cmdKey`, `optionKey`, …).
    var modifiers: UInt32

    /// `[mac] hotkey` unless rlord said nothing (an older rlord).
    static let defaultText = "ctrl+opt+o"

    enum Parsed: Equatable {
        /// "": no hotkey.
        case off
        case key(HotkeySpec)
        /// Why it can't be used (logged; no hotkey).
        case bad(String)
    }

    private static let modifierNames: [String: Int] = [
        "ctrl": controlKey, "control": controlKey, "opt": optionKey, "option": optionKey,
        "alt": optionKey, "cmd": cmdKey, "command": cmdKey, "shift": shiftKey,
    ]

    /// Key codes by name: physical keys on an ANSI keyboard (a letter is
    /// where it is on a US layout).
    private static let keyCodes: [String: Int] = {
        var k: [String: Int] = [
            "a": kVK_ANSI_A, "b": kVK_ANSI_B, "c": kVK_ANSI_C, "d": kVK_ANSI_D, "e": kVK_ANSI_E,
            "f": kVK_ANSI_F, "g": kVK_ANSI_G, "h": kVK_ANSI_H, "i": kVK_ANSI_I, "j": kVK_ANSI_J,
            "k": kVK_ANSI_K, "l": kVK_ANSI_L, "m": kVK_ANSI_M, "n": kVK_ANSI_N, "o": kVK_ANSI_O,
            "p": kVK_ANSI_P, "q": kVK_ANSI_Q, "r": kVK_ANSI_R, "s": kVK_ANSI_S, "t": kVK_ANSI_T,
            "u": kVK_ANSI_U, "v": kVK_ANSI_V, "w": kVK_ANSI_W, "x": kVK_ANSI_X, "y": kVK_ANSI_Y,
            "z": kVK_ANSI_Z,
            "0": kVK_ANSI_0, "1": kVK_ANSI_1, "2": kVK_ANSI_2, "3": kVK_ANSI_3, "4": kVK_ANSI_4,
            "5": kVK_ANSI_5, "6": kVK_ANSI_6, "7": kVK_ANSI_7, "8": kVK_ANSI_8, "9": kVK_ANSI_9,
            "space": kVK_Space,
        ]
        let f = [
            kVK_F1, kVK_F2, kVK_F3, kVK_F4, kVK_F5, kVK_F6, kVK_F7, kVK_F8, kVK_F9, kVK_F10,
            kVK_F11, kVK_F12, kVK_F13, kVK_F14, kVK_F15, kVK_F16, kVK_F17, kVK_F18, kVK_F19, kVK_F20,
        ]
        for (i, code) in f.enumerated() { k["f\(i + 1)"] = code }
        return k
    }()

    /// `ctrl+opt+o` and the like: modifiers and one key joined by `+`,
    /// any case, at least one of ctrl, opt or cmd (a key with shift alone
    /// or none would take typing from every app).
    static func parse(_ text: String) -> Parsed {
        let t = text.trimmingCharacters(in: .whitespaces).lowercased()
        if t.isEmpty { return .off }
        let parts = t.split(separator: "+", omittingEmptySubsequences: false)
            .map { $0.trimmingCharacters(in: .whitespaces) }
        if parts.contains(where: \.isEmpty) { return .bad("\"\(text)\": an empty part") }
        var mods = 0
        var key: Int?
        for p in parts {
            if let m = modifierNames[p] {
                if mods & m != 0 { return .bad("\"\(text)\": \(p) twice") }
                mods |= m
            } else if let k = keyCodes[p] {
                if key != nil { return .bad("\"\(text)\": more than one key") }
                key = k
            } else {
                return .bad("\"\(text)\": unknown key \"\(p)\"")
            }
        }
        guard let key else { return .bad("\"\(text)\": no key, only modifiers") }
        guard mods & (controlKey | optionKey | cmdKey) != 0 else {
            return .bad("\"\(text)\": needs ctrl, opt or cmd")
        }
        return .key(HotkeySpec(keyCode: UInt32(key), modifiers: UInt32(mods)))
    }
}

private let log = Logger(subsystem: "com.robot-lord.rlord.mac", category: "hotkey")

/// The last `[mac] hotkey` local mode's look-up saw, kept in the app's
/// folder (`last-hotkey.json`), so a launch that shows a remote, or finds
/// no rlord, still uses it: a user's "" (off) is never replaced by the
/// default. Nil: none seen yet, or rlord said nothing (the default).
struct HotkeyMemory {
    let file: URL

    init(dir: URL = AppData.dir) {
        file = dir.appendingPathComponent("last-hotkey.json")
    }

    private struct Kept: Codable { var text: String }

    func load() -> String? {
        guard let data = try? Data(contentsOf: file) else { return nil }
        return (try? JSONDecoder().decode(Kept.self, from: data))?.text
    }

    func save(_ text: String?) {
        guard let text else {
            try? FileManager.default.removeItem(at: file)
            return
        }
        guard text != load(), let data = try? JSONEncoder().encode(Kept(text: text)) else { return }
        try? FileManager.default.createDirectory(
            at: file.deletingLastPathComponent(), withIntermediateDirectories: true,
            attributes: [.posixPermissions: 0o700])
        try? data.write(to: file, options: .atomic)
    }
}

/// One registered hot key. `spec` is what the config asks for; `armed`
/// whether it should be held now. Registered when both say so.
@MainActor
final class GlobalHotkey {
    /// `rlor`: this app's hot keys.
    nonisolated static let signature: OSType = 0x726c_6f72

    var onPress: (() -> Void)?
    private(set) var spec: HotkeySpec?
    private(set) var armed = false
    private var ref: EventHotKeyRef?
    private var handler: EventHandlerRef?
    /// The last registration's status (`noErr`, or why not: another app
    /// holds the key).
    private(set) var status: OSStatus = noErr

    var isRegistered: Bool { ref != nil }

    /// The config's text (nil: rlord said nothing, the default).
    func configure(_ text: String?) {
        switch HotkeySpec.parse(text ?? HotkeySpec.defaultText) {
        case .off: set(nil)
        case .key(let s): set(s)
        case .bad(let why):
            log.error("[mac] hotkey isn't usable, so there is none: \(why, privacy: .public)")
            set(nil)
        }
    }

    func set(_ s: HotkeySpec?) {
        guard s != spec else { return }
        unregister()
        spec = s
        apply()
    }

    func arm(_ on: Bool) {
        guard on != armed else { return }
        armed = on
        apply()
    }

    private func apply() {
        guard armed, let spec else { return unregister() }
        guard ref == nil else { return }
        installHandler()
        var r: EventHotKeyRef?
        let id = EventHotKeyID(signature: Self.signature, id: 1)
        status = RegisterEventHotKey(spec.keyCode, spec.modifiers, id, GetApplicationEventTarget(), 0, &r)
        if status == noErr {
            ref = r
        } else {
            log.error("[mac] hotkey couldn't be registered (\(self.status, privacy: .public)): another app may hold it")
        }
    }

    private func unregister() {
        if let ref { UnregisterEventHotKey(ref) }
        ref = nil
    }

    private func installHandler() {
        guard handler == nil else { return }
        var type = EventTypeSpec(eventClass: OSType(kEventClassKeyboard), eventKind: UInt32(kEventHotKeyPressed))
        InstallEventHandler(
            GetApplicationEventTarget(), hotkeyPressed, 1, &type,
            Unmanaged.passUnretained(self).toOpaque(), &handler)
    }

    /// A press: ours only while registered.
    fileprivate func pressed(_ id: EventHotKeyID) -> Bool {
        guard id.signature == Self.signature, ref != nil else { return false }
        onPress?()
        return true
    }
}

/// Carbon's callback (a C function: no captures). It runs on the main
/// thread, where the application's event target lives.
private func hotkeyPressed(_ call: EventHandlerCallRef?, _ event: EventRef?, _ user: UnsafeMutableRawPointer?)
    -> OSStatus
{
    guard let event, let user else { return OSStatus(eventNotHandledErr) }
    var id = EventHotKeyID()
    let got = GetEventParameter(
        event, EventParamName(kEventParamDirectObject), EventParamType(typeEventHotKeyID), nil,
        MemoryLayout<EventHotKeyID>.size, nil, &id)
    guard got == noErr else { return got }
    let hotkey = Unmanaged<GlobalHotkey>.fromOpaque(user).takeUnretainedValue()
    let ours = MainActor.assumeIsolated { hotkey.pressed(id) }
    return ours ? noErr : OSStatus(eventNotHandledErr)
}
