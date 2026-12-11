// The standard main menu the app needs and nothing more (the user's call
// 7 in docs/working/mac-app.md): the app menu, Edit for the clipboard,
// Server (which rlord the window shows: this Mac or a paired computer, the
// app's one piece of native UI; its items are Servers.swift's, with no
// keys), Window. In AppKit the main menu sees a key equivalent before the web
// view, so the keys bound here are the ones the app keeps; every other key
// (Cmd-T, Cmd-K, Cmd-1…, Ctrl and Option chords) goes to the page, which
// gives it to the terminal or to its own keymap. Cmd-W is the standard
// close (call 4). A test lists the kept set: binding another key here
// takes it from the page.

import AppKit

enum MainMenu {
    /// `servers` fills the Server menu each time it opens.
    static func make(servers: NSMenuDelegate? = nil) -> NSMenu {
        let main = NSMenu()

        let app = submenu(main, "rlord")
        app.addItem(item("About rlord", #selector(NSApplication.orderFrontStandardAboutPanel(_:)), ""))
        app.addItem(.separator())
        let services = NSMenu(title: "Services")
        let servicesItem = NSMenuItem(title: "Services", action: nil, keyEquivalent: "")
        servicesItem.submenu = services
        app.addItem(servicesItem)
        NSApp?.servicesMenu = services
        app.addItem(.separator())
        app.addItem(item("Hide rlord", #selector(NSApplication.hide(_:)), "h"))
        app.addItem(item("Hide Others", #selector(NSApplication.hideOtherApplications(_:)), "h", [.command, .option]))
        app.addItem(item("Show All", #selector(NSApplication.unhideAllApplications(_:)), ""))
        app.addItem(.separator())
        app.addItem(item("Quit rlord", #selector(NSApplication.terminate(_:)), "q"))

        let edit = submenu(main, "Edit")
        edit.addItem(item("Undo", Selector(("undo:")), "z"))
        edit.addItem(item("Redo", Selector(("redo:")), "z", [.command, .shift]))
        edit.addItem(.separator())
        edit.addItem(item("Cut", #selector(NSText.cut(_:)), "x"))
        edit.addItem(item("Copy", #selector(NSText.copy(_:)), "c"))
        edit.addItem(item("Paste", #selector(NSText.paste(_:)), "v"))
        edit.addItem(item("Select All", #selector(NSText.selectAll(_:)), "a"))

        let server = submenu(main, "Server")
        server.delegate = servers
        // (Filled when it opens; an empty menu isn't shown.)
        server.addItem(NSMenuItem(title: "This Mac", action: nil, keyEquivalent: ""))

        let window = submenu(main, "Window")
        window.addItem(item("Close", #selector(NSWindow.performClose(_:)), "w"))
        window.addItem(item("Minimize", #selector(NSWindow.performMiniaturize(_:)), "m"))
        window.addItem(item("Zoom", #selector(NSWindow.performZoom(_:)), ""))
        window.addItem(item("Enter Full Screen", #selector(NSWindow.toggleFullScreen(_:)), "f", [.command, .control]))
        window.addItem(.separator())
        window.addItem(item("Bring All to Front", #selector(NSApplication.arrangeInFront(_:)), ""))
        NSApp?.windowsMenu = window

        return main
    }

    private static func submenu(_ main: NSMenu, _ title: String) -> NSMenu {
        let m = NSMenu(title: title)
        let i = NSMenuItem(title: title, action: nil, keyEquivalent: "")
        i.submenu = m
        main.addItem(i)
        return m
    }

    private static func item(
        _ title: String, _ action: Selector, _ key: String,
        _ mods: NSEvent.ModifierFlags = [.command]
    ) -> NSMenuItem {
        let i = NSMenuItem(title: title, action: action, keyEquivalent: key)
        if !key.isEmpty { i.keyEquivalentModifierMask = mods }
        return i
    }

    /// Every key equivalent in `menu`, as `cmd+shift+z` and the like
    /// (sorted): the keys the app keeps from the page.
    static func keptKeys(_ menu: NSMenu) -> [String] {
        var out: [String] = []
        func walk(_ m: NSMenu) {
            for i in m.items {
                if !i.keyEquivalent.isEmpty {
                    var parts: [String] = []
                    let f = i.keyEquivalentModifierMask
                    if f.contains(.control) { parts.append("ctrl") }
                    if f.contains(.option) { parts.append("opt") }
                    if f.contains(.shift) { parts.append("shift") }
                    if f.contains(.command) { parts.append("cmd") }
                    parts.append(i.keyEquivalent.lowercased())
                    out.append(parts.joined(separator: "+"))
                }
                if let s = i.submenu { walk(s) }
            }
        }
        walk(menu)
        return out.sorted()
    }
}
