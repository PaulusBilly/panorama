// Drives one Panorama process from outside: accessibility for finding things, events posted to
// that process for using them. `scripts/drive` compiles and runs it; see SKILL.md for the commands.
import AppKit
import ApplicationServices
import Carbon

struct Failure: Error { let message: String }
func fail(_ message: String) -> Failure { Failure(message: message) }

// MARK: Accessibility

func attribute<T>(_ element: AXUIElement, _ name: String) -> T? {
    var value: CFTypeRef?
    guard AXUIElementCopyAttributeValue(element, name as CFString, &value) == .success else { return nil }
    return value as? T
}

func frame(of element: AXUIElement) -> CGRect? {
    guard let position: AXValue = attribute(element, kAXPositionAttribute),
        let extent: AXValue = attribute(element, kAXSizeAttribute)
    else { return nil }
    var origin = CGPoint.zero, size = CGSize.zero
    AXValueGetValue(position, .cgPoint, &origin)
    AXValueGetValue(extent, .cgSize, &size)
    return CGRect(origin: origin, size: size)
}

struct Node {
    let element: AXUIElement
    let depth: Int
    let role: String
    let name: String
    let value: String
    let frame: CGRect
    let states: [String]
}

struct Target {
    let pid: pid_t
    let app: AXUIElement

    init(pid: pid_t) {
        self.pid = pid
        app = AXUIElementCreateApplication(pid)
        AXUIElementSetMessagingTimeout(app, 5)
    }

    func window() throws -> AXUIElement {
        // The window takes a moment to exist after the process does.
        for _ in 0..<60 {
            // On a locked screen macOS lists the application itself here, which would never end.
            let windows: [AXUIElement] = attribute(app, kAXWindowsAttribute) ?? []
            if let window = windows.first(where: { attribute($0, kAXRoleAttribute) == kAXWindowRole }) {
                return window
            }
            usleep(50_000)
        }
        throw fail("process \(pid) shows no window to accessibility")
    }

    func windowNumber() throws -> (id: Int, bounds: CGRect) {
        let list = CGWindowListCopyWindowInfo([.optionAll], kCGNullWindowID) as? [[String: Any]] ?? []
        let own = list.compactMap { info -> (id: Int, bounds: CGRect)? in
            guard info[kCGWindowOwnerPID as String] as? pid_t == pid,
                info[kCGWindowLayer as String] as? Int == 0,
                let id = info[kCGWindowNumber as String] as? Int,
                let raw = info[kCGWindowBounds as String] as? NSDictionary,
                let bounds = CGRect(dictionaryRepresentation: raw), bounds.width > 200
            else { return nil }
            return (id, bounds)
        }
        guard let best = own.max(by: { $0.bounds.width * $0.bounds.height < $1.bounds.width * $1.bounds.height })
        else { throw fail("process \(pid) has no window on screen") }
        return best
    }

    /// Whether other windows hide all of this one, going by a grid of points on it.
    func covered() throws -> Bool {
        let (id, bounds) = try windowNumber()
        let list = CGWindowListCopyWindowInfo([.optionOnScreenOnly], kCGNullWindowID) as? [[String: Any]] ?? []
        guard list.contains(where: { $0[kCGWindowNumber as String] as? Int == id }) else { return true }
        let above = list.prefix { $0[kCGWindowNumber as String] as? Int != id }.compactMap { info -> CGRect? in
            guard info[kCGWindowAlpha as String] as? Double == 1, let raw = info[kCGWindowBounds as String] as? NSDictionary
            else { return nil }
            return CGRect(dictionaryRepresentation: raw)
        }
        for x in stride(from: bounds.minX + 5, to: bounds.maxX, by: 20) {
            for y in stride(from: bounds.minY + 5, to: bounds.maxY, by: 20)
            where !above.contains(where: { $0.contains(CGPoint(x: x, y: y)) }) { return false }
        }
        return true
    }

    /// GPUI stops drawing a window that is wholly covered, and its accessibility tree stops with
    /// it. A resize still draws, so this makes the window a point taller and puts it back.
    func draw() throws {
        guard try covered() else { return }
        let window = try window()
        guard let value: AXValue = attribute(window, kAXSizeAttribute) else { return }
        var size = CGSize.zero
        AXValueGetValue(value, .cgSize, &size)
        for extra in [1.0, 0.0] {
            var next = CGSize(width: size.width, height: size.height + extra)
            AXUIElementSetAttributeValue(window, kAXSizeAttribute as CFString, AXValueCreate(.cgSize, &next)!)
            usleep(50_000)
        }
    }

    /// Every element in the window, in reading order, with frames relative to the window.
    func nodes() throws -> [Node] {
        let window = try window()
        let origin = frame(of: window)?.origin ?? .zero
        var found: [Node] = []
        func visit(_ element: AXUIElement, _ depth: Int) {
            let role: String = attribute(element, kAXRoleAttribute) ?? "?"
            let title: String = attribute(element, kAXTitleAttribute) ?? ""
            let description: String = attribute(element, kAXDescriptionAttribute) ?? ""
            var value = ""
            if let raw: AnyObject = attribute(element, kAXValueAttribute) { value = "\(raw)" }
            var states: [String] = []
            if attribute(element, kAXFocusedAttribute) == true { states.append("focused") }
            if attribute(element, kAXSelectedAttribute) == true { states.append("selected") }
            if attribute(element, kAXEnabledAttribute) == false { states.append("disabled") }
            if let help: String = attribute(element, kAXHelpAttribute), !help.isEmpty { states.append(help) }
            let box = (frame(of: element) ?? .zero).offsetBy(dx: -origin.x, dy: -origin.y)
            found.append(Node(
                element: element, depth: depth, role: role.replacingOccurrences(of: "AX", with: ""),
                name: title.isEmpty ? description : title, value: value, frame: box, states: states))
            let children: [AXUIElement] = attribute(element, kAXChildrenAttribute) ?? []
            for child in children { visit(child, depth + 1) }
        }
        visit(window, 0)
        return found
    }

    func matches(_ query: String, role: String?) throws -> [Node] {
        let candidates = try nodes().filter { node in
            node.depth > 0 && !node.frame.isEmpty && (role == nil || node.role.caseInsensitiveCompare(role!) == .orderedSame)
        }
        let texts = { (node: Node) in [node.name, node.value].filter { !$0.isEmpty } }
        let exact = candidates.filter { texts($0).contains { $0.caseInsensitiveCompare(query) == .orderedSame } }
        if !exact.isEmpty { return exact }
        return candidates.filter { texts($0).contains { $0.localizedCaseInsensitiveContains(query) } }
    }

    // MARK: Events, posted to this process only

    func post(_ event: CGEvent) {
        event.postToPid(pid)
        usleep(12_000)
    }

    /// Addresses an event to a place in this window. AppKit ignores a pointer event for a window
    /// in the background unless it carries the window's number and a location inside it; only a
    /// private function sets the second.
    func address(_ event: CGEvent, to point: CGPoint) throws {
        typealias SetWindowLocation = @convention(c) (CGEvent, CGPoint) -> Void
        let skyLight = dlopen("/System/Library/PrivateFrameworks/SkyLight.framework/SkyLight", RTLD_LAZY)
        guard let symbol = dlsym(skyLight, "CGEventSetWindowLocation")
        else { throw fail("this macOS has no CGEventSetWindowLocation; use press and key instead of the pointer") }
        let (id, bounds) = try windowNumber()
        // A press on the window's edge starts a resize.
        guard bounds.insetBy(dx: 6, dy: 6).offsetBy(dx: -bounds.minX, dy: -bounds.minY).contains(point)
        else { throw fail("\(Int(point.x)),\(Int(point.y)) is outside the window or on its edge") }
        event.location = CGPoint(x: bounds.minX + point.x, y: bounds.minY + point.y)
        let windowNumber = CGEventField(rawValue: 51)!
        for field in [windowNumber, .mouseEventWindowUnderMousePointer, .mouseEventWindowUnderMousePointerThatCanHandleThisEvent] {
            event.setIntegerValueField(field, value: Int64(id))
        }
        unsafeBitCast(symbol, to: SetWindowLocation.self)(event, point)
    }

    /// `point` is relative to the window's top left corner.
    func mouse(_ type: CGEventType, at point: CGPoint, clicks: Int = 0, button: CGMouseButton = .left) throws {
        guard let event = CGEvent(mouseEventSource: nil, mouseType: type, mouseCursorPosition: point, mouseButton: button)
        else { throw fail("could not create a mouse event") }
        event.setIntegerValueField(.mouseEventClickState, value: Int64(clicks))
        try address(event, to: point)
        post(event)
    }

    func click(at point: CGPoint, count: Int = 1, right: Bool = false) throws {
        try mouse(.mouseMoved, at: point)
        for click in 1...count {
            try mouse(right ? .rightMouseDown : .leftMouseDown, at: point, clicks: click, button: right ? .right : .left)
            try mouse(right ? .rightMouseUp : .leftMouseUp, at: point, clicks: click, button: right ? .right : .left)
        }
    }

    func scroll(at point: CGPoint, dx: Int, dy: Int) throws {
        try mouse(.mouseMoved, at: point)
        // Several small steps, as a trackpad sends, so lists load along the way.
        let steps = max(1, max(abs(dx), abs(dy)) / 60)
        for step in 0..<steps {
            let part = { (total: Int) in Int32(total * (step + 1) / steps - total * step / steps) }
            guard let event = CGEvent(
                scrollWheelEvent2Source: nil, units: .pixel, wheelCount: 2,
                wheel1: -part(dy), wheel2: -part(dx), wheel3: 0)
            else { throw fail("could not create a scroll event") }
            try address(event, to: point)
            post(event)
        }
    }

    func press(code: CGKeyCode, flags: CGEventFlags, text: String? = nil) throws {
        for down in [true, false] {
            guard let event = CGEvent(keyboardEventSource: nil, virtualKey: code, keyDown: down)
            else { throw fail("could not create a key event") }
            event.flags = flags
            if let text { event.keyboardSetUnicodeString(stringLength: text.utf16.count, unicodeString: Array(text.utf16)) }
            post(event)
        }
    }
}

// MARK: Keyboard

let namedKeys: [String: CGKeyCode] = [
    "enter": 36, "return": 36, "tab": 48, "space": 49, "backspace": 51, "escape": 53, "esc": 53,
    "left": 123, "right": 124, "down": 125, "up": 126, "home": 115, "end": 119, "pageup": 116,
    "pagedown": 121, "delete": 117,
]

/// Which key gives each character on the current layout. GPUI reads the key code, not the text.
let layout: [Character: (code: CGKeyCode, flags: CGEventFlags)] = {
    guard let source = TISCopyCurrentKeyboardLayoutInputSource()?.takeRetainedValue(),
        let raw = TISGetInputSourceProperty(source, kTISPropertyUnicodeKeyLayoutData)
    else { return [:] }
    let data = Unmanaged<CFData>.fromOpaque(raw).takeUnretainedValue() as Data
    var keys: [Character: (CGKeyCode, CGEventFlags)] = [:]
    let modifiers: [(UInt32, CGEventFlags)] = [
        (0, []), (2, .maskShift), (8, .maskAlternate), (10, [.maskShift, .maskAlternate]),
    ]
    data.withUnsafeBytes { bytes in
        let table = bytes.bindMemory(to: UCKeyboardLayout.self).baseAddress!
        for (state, flags) in modifiers {
            for code in CGKeyCode(0)..<CGKeyCode(51) {
                var dead: UInt32 = 0, length = 0
                var text = [UniChar](repeating: 0, count: 4)
                UCKeyTranslate(
                    table, code, UInt16(kUCKeyActionDown), state, UInt32(LMGetKbdType()),
                    OptionBits(kUCKeyTranslateNoDeadKeysMask), &dead, 4, &length, &text)
                guard length == 1, let character = String(utf16CodeUnits: text, count: 1).first,
                    keys[character] == nil
                else { continue }
                keys[character] = (code, flags)
            }
        }
    }
    return keys
}()

func parseKey(_ chord: String) throws -> (code: CGKeyCode, flags: CGEventFlags) {
    var parts = chord.lowercased().split(separator: "-", omittingEmptySubsequences: false).map(String.init)
    if chord.hasSuffix("-") { parts = Array(parts.dropLast(2)) + ["-"] }
    var flags: CGEventFlags = []
    for part in parts.dropLast() {
        switch part {
        case "cmd": flags.insert(.maskCommand)
        case "shift": flags.insert(.maskShift)
        case "alt": flags.insert(.maskAlternate)
        case "ctrl": flags.insert(.maskControl)
        default: throw fail("unknown modifier '\(part)'; use cmd, shift, alt or ctrl")
        }
    }
    let key = parts.last ?? ""
    if let code = namedKeys[key] { return (code, flags) }
    guard key.count == 1, let found = layout[Character(key)] else { throw fail("unknown key '\(key)'") }
    return (found.code, flags.union(found.flags))
}

// MARK: Commands

func describe(_ node: Node) -> String {
    let box = node.frame
    var line = "\(node.role)"
    if !node.name.isEmpty { line += " \"\(node.name)\"" }
    if !node.value.isEmpty && node.value != node.name { line += " =\"\(node.value)\"" }
    line += " [\(Int(box.minX)),\(Int(box.minY)) \(Int(box.width))x\(Int(box.height))]"
    if !node.states.isEmpty { line += " (\(node.states.joined(separator: ", ")))" }
    return line
}

func run() throws {
    var arguments = Array(CommandLine.arguments.dropFirst())
    func option(_ name: String) -> String? {
        guard let at = arguments.firstIndex(of: name), at + 1 < arguments.count else { return nil }
        let value = arguments[at + 1]
        arguments.removeSubrange(at...(at + 1))
        return value
    }
    func flag(_ name: String) -> Bool {
        guard let at = arguments.firstIndex(of: name) else { return false }
        arguments.remove(at: at)
        return true
    }
    guard arguments.count >= 2, let pid = pid_t(arguments[0]) else { throw fail("usage: drive.swift <pid> <command> [...]") }
    let command = arguments[1]
    arguments.removeFirst(2)
    let target = Target(pid: pid)

    func point(_ text: String) -> CGPoint? {
        let parts = text.split(separator: ",").compactMap { Double($0) }
        return parts.count == 2 && text.filter({ $0 == "," }).count == 1 ? CGPoint(x: parts[0], y: parts[1]) : nil
    }
    /// A place given as `x,y`, or as an element's name.
    func place(_ text: String, role: String?, nth: Int?) throws -> (CGPoint, String) {
        if let point = point(text) { return (point, text) }
        let node = try pick(text, role: role, nth: nth)
        let window = try target.windowNumber().bounds.size
        let visible = node.frame.intersection(CGRect(origin: .zero, size: window))
        guard !visible.isNull, visible.width > 1, visible.height > 1 else {
            throw fail("\(describe(node)) is outside the window; scroll to it first")
        }
        return (CGPoint(x: visible.midX, y: visible.midY), describe(node))
    }
    func pick(_ text: String, role: String?, nth: Int?) throws -> Node {
        let found = try target.matches(text, role: role)
        guard !found.isEmpty else { throw fail("nothing named '\(text)'; see `drive tree`") }
        if let nth {
            guard found.indices.contains(nth - 1) else { throw fail("only \(found.count) match '\(text)'") }
            return found[nth - 1]
        }
        guard found.count == 1 else {
            throw fail("\(found.count) match '\(text)'; add --role or --nth:\n" + found.enumerated()
                .map { "  \($0.offset + 1). \(describe($0.element))" }.joined(separator: "\n"))
        }
        return found[0]
    }
    func need(_ what: String) throws -> String {
        guard !arguments.isEmpty else { throw fail("\(command) needs \(what)") }
        return arguments.removeFirst()
    }

    // The last input has to show before the next one, or that lands on what was there before.
    if !["trusted", "window", "front", "activate", "menu"].contains(command) { try target.draw() }
    switch command {
    case "trusted":
        guard AXIsProcessTrusted() else { throw fail("no Accessibility permission for this terminal") }
        guard CGPreflightPostEventAccess() else { throw fail("no permission to post events") }
        guard CGPreflightScreenCaptureAccess() else { throw fail("no Screen Recording permission") }
    case "window":
        let (id, bounds) = try target.windowNumber()
        print("\(id) \(Int(bounds.width)) \(Int(bounds.height))")
    case "front":
        print(NSWorkspace.shared.frontmostApplication?.processIdentifier ?? 0)
    case "activate":
        let app = NSRunningApplication(processIdentifier: pid)
        app?.activate()
    case "warm":
        // Asking for the tree the first time turns it on; GPUI fills it with its next frame.
        for _ in 0..<50 {
            if try target.nodes().contains(where: { $0.depth > 1 && !$0.name.isEmpty }) { return }
            usleep(100_000)
            try target.draw()
        }
        throw fail("the accessibility tree stayed empty")
    case "draw":
        break
    case "focus":
        // The app tells accessibility where focus is only while it is the active app.
        guard NSRunningApplication(processIdentifier: pid)?.isActive == true
        else { throw fail("Panorama is in the background, where it reports no focus; look for the focus ring in a screenshot") }
        guard let focused: AXUIElement = attribute(target.app, kAXFocusedUIElementAttribute) else { throw fail("nothing has focus") }
        guard let node = try target.nodes().last(where: { CFEqual($0.element, focused) }) else { throw fail("focus is outside the window's tree") }
        print(describe(node))
    case "tree":
        let all = flag("--all")
        for node in try target.nodes() where all || !node.name.isEmpty || !node.value.isEmpty {
            print(String(repeating: "  ", count: node.depth) + describe(node))
        }
    case "find":
        let role = option("--role")
        let found = try target.matches(try need("a name"), role: role)
        guard !found.isEmpty else { throw fail("no match") }
        found.forEach { print(describe($0)) }
    case "click", "hover":
        let role = option("--role"), nth = option("--nth").flatMap { Int($0) }
        let count = flag("--double") ? 2 : 1, right = flag("--right")
        let (point, what) = try place(try need("a name or x,y"), role: role, nth: nth)
        if command == "hover" { try target.mouse(.mouseMoved, at: point) }
        else { try target.click(at: point, count: count, right: right) }
        print("\(command) \(what)")
    case "press":
        let role = option("--role"), nth = option("--nth").flatMap { Int($0) }
        let node = try pick(try need("a name"), role: role, nth: nth)
        let result = AXUIElementPerformAction(node.element, kAXPressAction as CFString)
        guard result == .success else { throw fail("\(describe(node)) can't be pressed (\(result.rawValue))") }
        print("press \(describe(node))")
    case "scroll":
        let place = option("--at").flatMap(point)
        let dy = Int(try need("a distance in points, positive for down")) ?? 0
        let dx = arguments.first.flatMap { Int($0) } ?? 0
        let size = try target.windowNumber().bounds.size
        try target.scroll(at: place ?? CGPoint(x: size.width / 2, y: size.height / 2), dx: dx, dy: dy)
    case "type":
        for character in try need("text") {
            let key = layout[character] ?? (character == " " ? (49, []) : nil)
            try target.press(code: key?.code ?? 0, flags: key?.flags ?? [], text: String(character))
        }
    case "key":
        guard !arguments.isEmpty else { throw fail("key needs a key, such as enter or cmd-shift-a") }
        for chord in arguments {
            let key = try parseKey(chord)
            try target.press(code: key.code, flags: key.flags)
        }
    case "menu":
        let title = try need("a menu item's title")
        guard let bar: AXUIElement = attribute(target.app, kAXMenuBarAttribute) else { throw fail("no menu bar") }
        var queue = [bar]
        while let element = queue.popLast() {
            if attribute(element, kAXTitleAttribute) == title, attribute(element, kAXRoleAttribute) == "AXMenuItem" {
                guard AXUIElementPerformAction(element, kAXPressAction as CFString) == .success else { throw fail("could not choose \(title)") }
                return
            }
            queue += attribute(element, kAXChildrenAttribute) ?? [AXUIElement]()
        }
        throw fail("no menu item '\(title)'")
    default:
        throw fail("unknown command '\(command)'")
    }
}

do { try run() } catch let error as Failure {
    FileHandle.standardError.write(Data((error.message + "\n").utf8))
    exit(1)
}
