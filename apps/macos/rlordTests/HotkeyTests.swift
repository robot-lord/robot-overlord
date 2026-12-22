// The global hotkey: the config's text as Carbon takes it, and a hot key
// that registers and hears its press.

import Carbon.HIToolbox
import XCTest

@testable import rlord

final class HotkeyParseTests: XCTestCase {
    func testTheDefaultAndItsSpellings() {
        let want = HotkeySpec.Parsed.key(
            HotkeySpec(keyCode: UInt32(kVK_ANSI_O), modifiers: UInt32(controlKey | optionKey)))
        for s in ["ctrl+opt+o", "CTRL+OPT+O", " opt + ctrl + o ", "control+option+o", "ctrl+alt+o"] {
            XCTAssertEqual(HotkeySpec.parse(s), want, s)
        }
        XCTAssertEqual(HotkeySpec.parse(HotkeySpec.defaultText), want)
    }

    func testOtherKeys() {
        XCTAssertEqual(
            HotkeySpec.parse("cmd+shift+space"),
            .key(HotkeySpec(keyCode: UInt32(kVK_Space), modifiers: UInt32(cmdKey | shiftKey))))
        XCTAssertEqual(
            HotkeySpec.parse("ctrl+f12"), .key(HotkeySpec(keyCode: UInt32(kVK_F12), modifiers: UInt32(controlKey))))
        XCTAssertEqual(
            HotkeySpec.parse("opt+7"), .key(HotkeySpec(keyCode: UInt32(kVK_ANSI_7), modifiers: UInt32(optionKey))))
    }

    func testEmptyIsOff() {
        XCTAssertEqual(HotkeySpec.parse(""), .off)
        XCTAssertEqual(HotkeySpec.parse("  "), .off)
    }

    func testBadOnesSayWhy() {
        for s in [
            "o", "shift+o", "ctrl+opt", "ctrl++o", "ctrl+opt+o+p", "ctrl+ctrl+o", "ctrl+opt+é",
            "ctrl+opt+f21", "hyper+o", "ctrl-opt-o", "+", "false",
        ] {
            guard case .bad(let why) = HotkeySpec.parse(s) else { return XCTFail("\(s) was taken") }
            XCTAssertTrue(why.contains("\""), why)
        }
    }
}

@MainActor
final class GlobalHotkeyTests: XCTestCase {
    /// A press of `spec`'s hot key, as Carbon sends one.
    func press(_ id: UInt32 = 1) -> OSStatus {
        var event: EventRef?
        CreateEvent(
            nil, OSType(kEventClassKeyboard), UInt32(kEventHotKeyPressed), 0,
            EventAttributes(kEventAttributeNone), &event)
        guard let event else { return OSStatus(eventInternalErr) }
        defer { ReleaseEvent(event) }
        var hk = EventHotKeyID(signature: GlobalHotkey.signature, id: id)
        SetEventParameter(
            event, EventParamName(kEventParamDirectObject), EventParamType(typeEventHotKeyID),
            MemoryLayout<EventHotKeyID>.size, &hk)
        return SendEventToEventTarget(event, GetApplicationEventTarget())
    }

    /// Registered while armed, its press heard; let go when disarmed or
    /// turned off. (A key no one uses, so the test never meets a real one.)
    func testItRegistersAndHearsItsPress() {
        let h = GlobalHotkey()
        var presses = 0
        h.onPress = { presses += 1 }
        h.configure("ctrl+opt+cmd+shift+f19")
        XCTAssertFalse(h.isRegistered, "not armed yet")
        h.arm(true)
        XCTAssertTrue(h.isRegistered)
        XCTAssertEqual(h.status, noErr)
        XCTAssertEqual(press(), noErr)
        XCTAssertEqual(presses, 1)
        // In the window: let go, a press isn't ours.
        h.arm(false)
        XCTAssertFalse(h.isRegistered)
        XCTAssertNotEqual(press(), noErr)
        XCTAssertEqual(presses, 1)
        // Turned off in the config, or a bad value: none.
        h.arm(true)
        XCTAssertTrue(h.isRegistered)
        h.configure("")
        XCTAssertFalse(h.isRegistered)
        h.configure("ctrl+opt+cmd+shift+f19")
        XCTAssertTrue(h.isRegistered)
        h.configure("nonsense")
        XCTAssertFalse(h.isRegistered)
        XCTAssertNil(h.spec)
    }
}

/// The last `[mac] hotkey` the look-up saw is what a launch uses: off
/// stays off, never the default; nothing seen is the default.
@MainActor
final class HotkeyMemoryTests: XCTestCase {
    func testTheLastSeenHotkeyIsKept() throws {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent("rlord-hotkey-\(UUID().uuidString)")
        defer { try? FileManager.default.removeItem(at: dir) }
        let m = HotkeyMemory(dir: dir)
        XCTAssertNil(m.load())
        // What a launch registers, for what was kept.
        func launch() -> HotkeySpec? {
            let h = GlobalHotkey()
            h.configure(HotkeyMemory(dir: dir).load())
            return h.spec
        }
        guard case .key(let def) = HotkeySpec.parse(HotkeySpec.defaultText) else { return XCTFail() }
        XCTAssertEqual(launch(), def)
        // Off: kept as off, across launches.
        m.save("")
        XCTAssertEqual(m.load(), "")
        XCTAssertNil(launch())
        // Another key.
        m.save("cmd+shift+space")
        XCTAssertEqual(launch(), HotkeySpec(keyCode: UInt32(kVK_Space), modifiers: UInt32(cmdKey | shiftKey)))
        // rlord said nothing (an older one): the default again.
        m.save(nil)
        XCTAssertNil(m.load())
        XCTAssertEqual(launch(), def)
    }
}
