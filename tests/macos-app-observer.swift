import AppKit
import ApplicationServices

func attribute(_ element: AXUIElement, _ name: String) -> CFTypeRef? {
    var value: CFTypeRef?
    return AXUIElementCopyAttributeValue(element, name as CFString, &value) == .success ? value : nil
}

func elements(_ element: AXUIElement, _ name: String) -> [AXUIElement] {
    attribute(element, name) as? [AXUIElement] ?? []
}

func element(_ value: CFTypeRef?) -> AXUIElement? {
    guard let value, CFGetTypeID(value) == AXUIElementGetTypeID() else { return nil }
    return (value as! AXUIElement)
}

func nodes(_ root: AXUIElement) -> [AXUIElement] {
    var queue = [root]
    var index = 0
    while index < queue.count, index < 400 {
        let children = elements(queue[index], "AXChildren")
        queue.append(contentsOf: children.prefix(max(0, 400 - queue.count)))
        index += 1
    }
    return queue
}

func path(_ value: CFTypeRef?) -> String? {
    let url: URL?
    if let item = value as? URL {
        url = item
    } else if let item = value as? String {
        url = URL(string: item)
    } else {
        url = nil
    }
    guard let url, url.isFileURL else { return nil }
    return url.resolvingSymlinksInPath().path
}

func identity(_ node: AXUIElement) -> String {
    for key in ["AXTitle", "AXDescription", "AXIdentifier", "AXValue"] {
        if let value = attribute(node, key) as? String, !value.isEmpty { return value }
    }
    return ""
}

func bounds(_ node: AXUIElement) -> CGRect? {
    guard let pos = attribute(node, "AXPosition"), CFGetTypeID(pos) == AXValueGetTypeID(),
          let size = attribute(node, "AXSize"), CFGetTypeID(size) == AXValueGetTypeID() else { return nil }
    var point = CGPoint.zero
    var extent = CGSize.zero
    guard AXValueGetValue(pos as! AXValue, .cgPoint, &point),
          AXValueGetValue(size as! AXValue, .cgSize, &extent),
          extent.width > 0, extent.height > 0 else { return nil }
    return CGRect(origin: point, size: extent)
}

func center(_ node: AXUIElement) -> [String: Double]? {
    guard let rect = bounds(node) else { return nil }
    return ["x": rect.midX, "y": rect.midY]
}

// Only report contents for a window or web area with the specified temporary file URL.
func inspect(_ input: [String: String]) -> [String: Any] {
    if input["command"] == "clipboard-status" {
        let board = NSPasteboard.general
        let before = board.changeCount
        guard let items = board.pasteboardItems else { return [:] }
        let plain = items.count == 1 && items[0].types == [.string]
        guard before == board.changeCount else { return [:] }
        return ["empty": items.isEmpty, "unsupported": !items.isEmpty && !plain, "changeCount": before]
    }
    guard let bundle = input["bundle"] else { return ["present": false] }
    let runningApps = NSRunningApplication.runningApplications(withBundleIdentifier: bundle)
    if input["command"] == "application-state" || input["command"] == "quit-empty-application" {
        let instances = runningApps.map { running in
            let app = AXUIElementCreateApplication(running.processIdentifier)
            let windows = attribute(app, "AXWindows") as? [AXUIElement]
            return ["pid": Int(running.processIdentifier), "windows": windows?.count ?? -1]
        }
        if input["command"] == "application-state" {
            let pids = Set(instances.compactMap { $0["pid"] })
            let windows = CGWindowListCopyWindowInfo([.optionAll, .excludeDesktopElements], kCGNullWindowID)
                as? [[String: Any]] ?? []
            let windowIDs = windows.compactMap { window -> Int? in
                guard let pid = window[kCGWindowOwnerPID as String] as? Int, pids.contains(pid),
                      window[kCGWindowLayer as String] as? Int == 0 else { return nil }
                return window[kCGWindowNumber as String] as? Int
            }
            return ["instances": instances, "windowIDs": windowIDs]
        }
        guard bundle != "com.apple.finder", let requested = input["pid"].flatMap(Int.init),
              instances.contains(["pid": requested, "windows": 0]),
              let running = runningApps.first(where: { Int($0.processIdentifier) == requested }) else {
            return ["requested": false]
        }
        return ["requested": running.terminate()]
    }
    guard let target = input["path"], let running = runningApps.first else { return ["present": false] }
    let wanted = URL(fileURLWithPath: target).resolvingSymlinksInPath().path
    let app = AXUIElementCreateApplication(running.processIdentifier)
    let system = AXUIElementCreateSystemWide()
    var focusedPID: pid_t = 0
    if let active = element(attribute(system, "AXFocusedApplication")) {
        AXUIElementGetPid(active, &focusedPID)
    }
    if focusedPID == 0 {
        // AXFocusedApplication can return cannotComplete for command-line clients.
        // WindowServer provides live ordering without NSWorkspace's process-local cache.
        let onscreen = CGWindowListCopyWindowInfo(
            [.optionOnScreenOnly, .excludeDesktopElements], kCGNullWindowID
        ) as? [[String: Any]] ?? []
        if let first = onscreen.first(where: { ($0[kCGWindowLayer as String] as? Int) == 0 }) {
            focusedPID = first[kCGWindowOwnerPID as String] as? pid_t ?? 0
        }
    }
    let isFront = focusedPID == running.processIdentifier
    let selectedWindow = element(attribute(app, "AXFocusedWindow")) ?? element(attribute(app, "AXMainWindow"))
    let windows = elements(app, "AXWindows")
    var diagnostics: [String: Any] = ["present": false, "frontmost": isFront, "windowCount": windows.count]
    for window in windows {
        let focused = selectedWindow.map { CFEqual(window, $0) } ?? false
        let windowTitle = attribute(window, "AXTitle") as? String ?? ""
        if let title = input["title"], windowTitle.contains(title) {
            diagnostics["matchingTitle"] = true
            diagnostics["focusedWindow"] = focused
            diagnostics["documentAttribute"] = attribute(window, "AXDocument") != nil
        }
        let body: AXUIElement
        if bundle == "com.apple.Safari" {
            guard let title = input["title"] else { continue }
            if !windowTitle.contains(title) {
                let tabExists = nodes(window).contains { node in
                    let role = attribute(node, "AXRole") as? String
                    return (role == "AXTab" || role == "AXRadioButton") && identity(node) == title
                }
                if tabExists { diagnostics["tabStillPresent"] = true }
                continue
            }
            guard let page = nodes(window).first(where: {
                      attribute($0, "AXRole") as? String == "AXWebArea" && path(attribute($0, "AXURL")) == wanted
                  }) else { continue }
            body = page
        } else if bundle == "com.apple.finder" {
            // Finder supplies a window title but may omit AXDocument for a folder window.
            // The title is unique to the directory created by this run.
            guard windowTitle == input["title"] else { continue }
            let shownPath = path(attribute(window, "AXDocument"))
            guard shownPath == nil || shownPath == wanted else { continue }
            body = window
        } else {
            guard path(attribute(window, "AXDocument")) == wanted else { continue }
            body = window
        }
        let appElements = nodes(body)
        let searchLabel = input["label"]
        let text: AXUIElement?
        if let label = searchLabel {
            text = appElements.first { node in
                ["AXTitle", "AXDescription", "AXIdentifier"].contains {
                    attribute(node, $0) as? String == label
                }
            }
        } else {
            text = appElements.first { attribute($0, "AXRole") as? String == "AXTextArea" }
        }
        let focusedElement = element(attribute(app, "AXFocusedUIElement"))
        var result: [String: Any] = [
            "present": true, "focused": focused && isFront, "appFrontmost": isFront,
            "focusedWindow": focused,
            "pid": running.processIdentifier, "title": windowTitle,
            "editorFocused": text.flatMap { item in focusedElement.map { CFEqual(item, $0) } } ?? false,
            "value": text.flatMap { attribute($0, "AXValue") as? String } ?? "",
        ]
        if let rect = bounds(window) {
            result["windowBounds"] = ["x": rect.minX, "y": rect.minY, "width": rect.width, "height": rect.height]
        }
        if bundle == "com.apple.finder" {
            var selected = Set<String>()
            for node in appElements {
                if attribute(node, "AXSelected") as? Bool == true {
                    selected.formUnion(nodes(node).map(identity))
                }
                for key in ["AXSelectedChildren", "AXSelectedRows"] {
                    selected.formUnion(elements(node, key).flatMap { nodes($0).map(identity) })
                }
            }
            result["selected"] = selected.sorted()
            if let label = searchLabel {
                let candidates = appElements.filter { node in
                    let role = attribute(node, "AXRole") as? String
                    guard ["AXImage", "AXCell", "AXTextField", "AXStaticText"].contains(role) else { return false }
                    let name = identity(node)
                    return name == label || name == (label as NSString).deletingPathExtension ||
                        path(attribute(node, "AXURL")) == wanted + "/" + label
                }
                result["points"] = candidates.compactMap(center)
                if candidates.isEmpty {
                    result["fileLabels"] = appElements.map(identity).filter { $0.contains(label) }
                }
            }
        }
        return result
    }
    return diagnostics
}

while let line = readLine() {
    let request = try? JSONDecoder().decode([String: String].self, from: Data(line.utf8))
    let result: [String: Any] = request.map(inspect) ?? ["error": "Invalid observer request"]
    let response = try JSONSerialization.data(withJSONObject: result)
    print(String(decoding: response, as: UTF8.self))
    fflush(stdout)
}
