import AppKit

// The harness reads this process's state independently of MCP responses.
final class Fixture: NSObject, NSApplicationDelegate {
    let main = NSWindow()
    let second = NSWindow()
    let editor = NSTextView()
    let submit = NSButton()
    var mainClicks = 0
    var secondClicks = 0
    var ownsClipboard = false
    let clipboardMarker = "desk-pilot-p6-" + UUID().uuidString

    func applicationDidFinishLaunching(_ notification: Notification) {
        let menuBar = NSMenu()
        let appItem = NSMenuItem()
        appItem.submenu = NSMenu()
        menuBar.addItem(appItem)
        let editItem = NSMenuItem()
        let edit = NSMenu(title: "Edit")
        edit.addItem(withTitle: "Paste", action: #selector(NSText.paste(_:)), keyEquivalent: "v")
        edit.addItem(withTitle: "Select All", action: #selector(NSText.selectAll(_:)), keyEquivalent: "a")
        editItem.submenu = edit
        menuBar.addItem(editItem)
        NSApp.mainMenu = menuBar

        let size = NSSize(width: 540, height: 320)
        for (window, title) in [(main, "P6 Main"), (second, "P6 Second")] {
            window.styleMask = [.titled, .closable]
            window.setContentSize(size)
            window.title = title
            window.isReleasedWhenClosed = false
            window.center()
            window.contentView?.wantsLayer = true
            let color = window === main
                ? NSColor(srgbRed: 0.12, green: 0.34, blue: 0.72, alpha: 1)
                : NSColor(srgbRed: 0.12, green: 0.70, blue: 0.32, alpha: 1)
            window.contentView?.layer?.backgroundColor = color.cgColor
        }
        let origin = second.frame.origin
        second.setFrameOrigin(NSPoint(x: origin.x + 24, y: origin.y - 18))

        editor.frame = NSRect(x: 30, y: 100, width: 480, height: 160)
        editor.isRichText = false
        editor.isAutomaticQuoteSubstitutionEnabled = false
        editor.isAutomaticDashSubstitutionEnabled = false
        editor.isAutomaticTextReplacementEnabled = false
        editor.setAccessibilityLabel("P6 Editor")
        editor.setAccessibilityIdentifier("p6-editor")
        main.contentView?.addSubview(editor)

        for (window, button, action) in [
            (main, submit, #selector(clickMain)),
            (second, NSButton(), #selector(clickSecond)),
        ] {
            button.frame = NSRect(x: 30, y: 30, width: 140, height: 40)
            button.title = "P6 Submit"
            button.bezelStyle = .rounded
            button.setAccessibilityIdentifier("p6-submit")
            button.target = self
            button.action = action
            window.contentView?.addSubview(button)
        }

        main.makeKeyAndOrderFront(nil)
        main.makeFirstResponder(editor)
        NSApp.activate(ignoringOtherApps: true)
        reply(state())

        DispatchQueue.global().async {
            while let line = readLine() {
                DispatchQueue.main.async { self.command(line) }
            }
            DispatchQueue.main.async { NSApp.terminate(nil) }
        }
    }

    @objc func clickMain() { mainClicks += 1 }
    @objc func clickSecond() { secondClicks += 1 }

    func state() -> [String: Any] {
        [
            "pid": ProcessInfo.processInfo.processIdentifier,
            "active": NSApp.isActive,
            "window": NSApp.keyWindow?.title ?? "",
            "windowID": NSApp.keyWindow?.windowNumber ?? 0,
            "editorFocused": main.firstResponder === editor,
            "text": editor.string,
            "mainClicks": mainClicks,
            "secondClicks": secondClicks,
            "clipboardRestored": ownsClipboard && NSPasteboard.general.string(forType: .string) == clipboardMarker,
        ]
    }

    func reply(_ data: [String: Any]) {
        let bytes = try! JSONSerialization.data(withJSONObject: data)
        print(String(decoding: bytes, as: UTF8.self))
        fflush(stdout)
    }

    func command(_ line: String) {
        switch line {
        case "main":
            second.orderOut(nil)
            main.makeKeyAndOrderFront(nil)
            main.makeFirstResponder(editor)
        case "second":
            second.makeKeyAndOrderFront(nil)
        case "reset":
            editor.string = ""
            main.makeFirstResponder(editor)
        case "move":
            submit.setFrameOrigin(NSPoint(x: 300, y: 30))
        case "unmove":
            submit.setFrameOrigin(NSPoint(x: 30, y: 30))
        case "disable":
            submit.isEnabled = false
        case "enable":
            submit.isEnabled = true
        case "clipboard":
            // Begin only on an empty pasteboard, which the fixture can restore safely.
            let board = NSPasteboard.general
            guard board.pasteboardItems?.isEmpty != false else {
                reply(["error": "Pasteboard is occupied. Clipboard cases are skipped."])
                return
            }
            board.clearContents()
            guard board.writeObjects([clipboardMarker as NSString]) else {
                reply(["error": "Could not seed a test marker on the empty clipboard."])
                return
            }
            ownsClipboard = true
        case "restoreClipboard":
            if !restoreClipboard() {
                reply(["error": "The clipboard changed. The fixture left those contents intact."])
                return
            }
        case "state":
            break
        default:
            reply(["error": "Unknown fixture command"])
            return
        }
        reply(state())
    }

    @discardableResult
    func restoreClipboard() -> Bool {
        guard ownsClipboard else { return true }
        ownsClipboard = false
        let board = NSPasteboard.general
        guard let items = board.pasteboardItems, items.count == 1,
              items[0].types == [.string], items[0].string(forType: .string) == clipboardMarker else {
            return false
        }
        board.clearContents()
        return board.pasteboardItems?.isEmpty == true
    }

    func applicationWillTerminate(_ notification: Notification) {
        restoreClipboard()
    }
}

if CommandLine.arguments.count == 3, CommandLine.arguments[1] == "--inspect-image" {
    let url = URL(fileURLWithPath: CommandLine.arguments[2])
    guard let bytes = try? Data(contentsOf: url), let image = NSBitmapImageRep(data: bytes) else { exit(1) }
    let width = image.pixelsWide
    let height = image.pixelsHigh
    // The fixture's right edge shows the window background beside the editor.
    let x = Int(Double(width) * 0.97)
    let samples: [[CGFloat]] = [0.25, 0.75].map { fraction in
        let y = Int(Double(height) * fraction)
        let c = image.colorAt(x: x, y: y)?.usingColorSpace(.sRGB)
        return [c?.redComponent ?? 0, c?.greenComponent ?? 0, c?.blueComponent ?? 0]
    }
    let data = try JSONSerialization.data(withJSONObject: ["width": width, "height": height, "samples": samples])
    print(String(decoding: data, as: UTF8.self))
} else {
    let app = NSApplication.shared
    let fixture = Fixture()
    app.setActivationPolicy(.regular)
    app.delegate = fixture
    app.run()
}
