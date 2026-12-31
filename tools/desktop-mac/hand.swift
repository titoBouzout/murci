// The eyes and hands of `checks.py`: what is on the screen, said in JSON, and
// the mouse, the keyboard and the keyboard's layout, moved as a person would.
import AppKit
import ApplicationServices
import Carbon

let asked = Array(CommandLine.arguments.dropFirst())

func fail(_ why: String) -> Never {
    FileHandle.standardError.write((why + "\n").data(using: .utf8)!)
    exit(1)
}

func say(_ what: Any) {
    guard let said = try? JSONSerialization.data(withJSONObject: what, options: [.fragmentsAllowed]) else { fail("not JSON: \(what)") }
    print(String(data: said, encoding: .utf8)!)
}

func box(_ rect: CGRect) -> [Double] {
    [Double(rect.minX), Double(rect.minY), Double(rect.width), Double(rect.height)]
}

// MARK: what there is

/// Those on the screen from the front to the back, and then the rest.
func windows() -> [[String: Any]] {
    let list = { (which: CGWindowListOption) in CGWindowListCopyWindowInfo(which, kCGNullWindowID) as? [[String: Any]] ?? [] }
    let number = { (one: [String: Any]) in one[kCGWindowNumber as String] as? Int ?? 0 }
    let shown = list([.optionOnScreenOnly])
    let numbers = Set(shown.map(number))
    return (shown + list([.optionAll]).filter { !numbers.contains(number($0)) }).map { one in
        let bounds = (one[kCGWindowBounds as String] as? NSDictionary).flatMap { CGRect(dictionaryRepresentation: $0 as CFDictionary) } ?? .zero
        return [
            "pid": one[kCGWindowOwnerPID as String] as? Int ?? 0,
            "id": one[kCGWindowNumber as String] as? Int ?? 0,
            "owner": one[kCGWindowOwnerName as String] as? String ?? "",
            "name": one[kCGWindowName as String] as? String ?? "",
            "layer": one[kCGWindowLayer as String] as? Int ?? 0,
            "shown": one[kCGWindowIsOnscreen as String] as? Bool ?? false,
            "box": box(bounds),
        ]
    }
}

func attribute(_ element: AXUIElement, _ name: String) -> AnyObject? {
    var value: AnyObject?
    AXUIElementCopyAttributeValue(element, name as CFString, &value)
    return value
}

/// Every element below this one that says anything, with where it is.
func named(_ element: AXUIElement, _ depth: Int, _ found: inout [[String: Any]]) {
    let role = attribute(element, kAXRoleAttribute) as? String ?? ""
    let kind = attribute(element, kAXSubroleAttribute) as? String ?? ""
    let says = [kAXTitleAttribute, kAXDescriptionAttribute, kAXValueAttribute, "AXFilename"].compactMap { attribute(element, $0) as? String }.filter { !$0.isEmpty }
    if !says.isEmpty || !kind.isEmpty {
        var origin = CGPoint.zero
        var size = CGSize.zero
        if let place = attribute(element, kAXPositionAttribute), CFGetTypeID(place) == AXValueGetTypeID() {
            AXValueGetValue(place as! AXValue, .cgPoint, &origin)
        }
        if let extent = attribute(element, kAXSizeAttribute), CFGetTypeID(extent) == AXValueGetTypeID() {
            AXValueGetValue(extent as! AXValue, .cgSize, &size)
        }
        found.append(["role": role, "kind": kind, "says": says, "box": box(CGRect(origin: origin, size: size))])
    }
    guard depth < 14, let children = attribute(element, kAXChildrenAttribute) as? [AXUIElement] else { return }
    // The menu bar is long, and nobody asks for it.
    children.prefix(200).forEach { if (attribute($0, kAXRoleAttribute) as? String) != "AXMenuBar" { named($0, depth + 1, &found) } }
}

// MARK: the keyboard

let keys: [String: CGKeyCode] = [
    "a": 0, "s": 1, "d": 2, "f": 3, "h": 4, "g": 5, "z": 6, "x": 7, "c": 8, "v": 9, "b": 11, "q": 12, "w": 13, "e": 14, "r": 15, "y": 16, "t": 17,
    "1": 18, "2": 19, "3": 20, "4": 21, "6": 22, "5": 23, "=": 24, "9": 25, "7": 26, "-": 27, "8": 28, "0": 29, "]": 30, "o": 31, "u": 32, "[": 33,
    "i": 34, "p": 35, "enter": 36, "l": 37, "j": 38, "'": 39, "k": 40, ";": 41, "\\": 42, ",": 43, "/": 44, "n": 45, "m": 46, ".": 47, "tab": 48,
    "space": 49, "`": 50, "backspace": 51, "escape": 53, "f5": 96, "f6": 97, "f7": 98, "f3": 99, "f8": 100, "f9": 101, "f10": 109, "f4": 118, "f2": 120, "f1": 122,
    "home": 115, "delete": 117, "end": 119, "left": 123, "right": 124, "down": 125, "up": 126,
]
let holds: [String: (CGKeyCode, CGEventFlags)] = [
    "cmd": (55, .maskCommand), "shift": (56, .maskShift), "alt": (58, .maskAlternate), "ctrl": (59, .maskControl),
]
let source = CGEventSource(stateID: .hidSystemState)
var held: CGEventFlags = []
/// How long after each key, in milliseconds.
var pace: UInt32 = 25

func strike(_ key: CGKeyCode, _ isDown: Bool, repeats: Bool = false, text: String? = nil) {
    guard let event = CGEvent(keyboardEventSource: source, virtualKey: key, keyDown: isDown) else { fail("no key event") }
    event.flags = held
    if repeats { event.setIntegerValueField(.keyboardEventAutorepeat, value: 1) }
    if let text { event.keyboardSetUnicodeString(stringLength: text.utf16.count, unicodeString: Array(text.utf16)) }
    event.post(tap: .cghidEventTap)
    usleep(pace * 1000)
}

func hold(_ name: String, _ isDown: Bool) {
    guard let (key, flag) = holds[name] else { fail("no such key to hold: \(name)") }
    if isDown { held.insert(flag) } else { held.remove(flag) }
    strike(key, isDown)
}

func code(_ name: String) -> CGKeyCode {
    guard let key = keys[name] else { fail("no such key: \(name)") }
    return key
}

/// `cmd+shift+s`, `text:any`, `keep:e*8` for a key held down, `wait:300`, `pace:1`.
func key(_ step: String) {
    if let text = step.dropping("text:") {
        text.forEach { strike(0, true, text: String($0)); strike(0, false, text: String($0)) }
    } else if let time = step.dropping("pace:").flatMap({ UInt32($0) }) {
        pace = time
    } else if let kept = step.dropping("keep:") {
        let parts = kept.split(separator: "*")
        let key = code(String(parts[0]))
        for n in 0..<Int(parts[1])! { strike(key, true, repeats: n > 0) }
        strike(key, false)
    } else if !waited(step) {
        var names = step.split(separator: "+").map(String.init)
        let last = code(names.removeLast())
        names.forEach { hold($0, true) }
        strike(last, true)
        strike(last, false)
        names.reversed().forEach { hold($0, false) }
        usleep(pace * 2400)
    }
}

// MARK: the mouse

var at = CGEvent(source: nil)?.location ?? .zero
var button: CGMouseButton?
var clicks: Int64 = 1

func point(_ kind: CGEventType, _ which: CGMouseButton = .left, then pause: UInt32 = 12_000) {
    guard let event = CGEvent(mouseEventSource: source, mouseType: kind, mouseCursorPosition: at, mouseButton: which) else { fail("no mouse event") }
    event.flags = held
    if kind != .mouseMoved { event.setIntegerValueField(.mouseEventClickState, value: clicks) }
    event.post(tap: .cghidEventTap)
    usleep(pause)
}

/// Turn the wheel this many lines, up being more than none.
func wheel(_ lines: Int32) {
    for _ in 0..<abs(lines) {
        guard let event = CGEvent(scrollWheelEvent2Source: source, units: .line, wheelCount: 1, wheel1: lines.signum(), wheel2: 0, wheel3: 0) else { fail("no wheel event") }
        event.flags = held
        event.location = at
        event.post(tap: .cghidEventTap)
        usleep(20_000)
    }
}

/// Two fingers going apart on a trackpad, or together: the system has the event,
/// and says what is in it in no header.
func pinch(_ by: Double) {
    let steps = 10
    for n in 0...steps {
        guard let event = CGEvent(source: source), let kind = CGEventType(rawValue: 29) else { fail("no gesture event") }
        let set = { (field: UInt32, value: Int64) in event.setIntegerValueField(CGEventField(rawValue: field)!, value: value) }
        event.type = kind
        event.location = at
        // That it is a magnification, and whether it begins, goes on or ends.
        set(110, 8)
        set(132, n == 0 ? 1 : n == steps ? 4 : 2)
        event.setDoubleValueField(CGEventField(rawValue: 113)!, value: n == 0 || n == steps ? 0 : by / Double(steps - 1))
        event.post(tap: .cghidEventTap)
        usleep(20_000)
    }
}

/// `to:x,y`, `down`, `drag` for a press that is on its way at once, `held` for a button an earlier hand has down, `up`, `click`, `right`, `twice`, `wheel:-3`, `pinch:0.5`, `hold:ctrl`, `free:ctrl`, `key:escape`, `wait:300`, `until:/a/file` that is there.
func mouse(_ step: String) {
    if let place = step.dropping("to:") {
        let parts = place.split(separator: ",").map { CGFloat(Double(String($0)) ?? 0) }
        let (from, steps) = (at, 12)
        for n in 1...steps {
            let part = CGFloat(n) / CGFloat(steps)
            at = CGPoint(x: from.x + (parts[0] - from.x) * part, y: from.y + (parts[1] - from.y) * part)
            point(button == nil ? .mouseMoved : .leftMouseDragged)
        }
        usleep(60_000)
    } else if let lines = step.dropping("wheel:").flatMap({ Int32($0) }) {
        wheel(lines)
        usleep(200_000)
    } else if let by = step.dropping("pinch:").flatMap({ Double($0) }) {
        pinch(by)
        usleep(200_000)
    } else if let name = step.dropping("hold:") {
        hold(name, true)
    } else if let name = step.dropping("free:") {
        hold(name, false)
    } else if let name = step.dropping("key:") {
        key(name)
    } else if !waited(step) {
        switch step {
        case "down": button = .left; point(.leftMouseDown); usleep(80_000)
        // Nothing comes between the two, or a slow machine makes it a press that is held still.
        case "drag":
            button = .left
            point(.leftMouseDown, then: 0)
            at.x += 10
            point(.leftMouseDragged)
        case "held": button = .left
        case "up": button = nil; point(.leftMouseUp)
        case "click": mouse("down"); mouse("up")
        case "twice": mouse("click"); clicks = 2; mouse("click"); clicks = 1
        case "right": point(.rightMouseDown, .right); usleep(80_000); point(.rightMouseUp, .right)
        default: fail("no such step: \(step)")
        }
        usleep(60_000)
    }
}

func waited(_ step: String) -> Bool {
    if let file = step.dropping("until:") {
        for _ in 0..<600 where !FileManager.default.fileExists(atPath: file) { usleep(50_000) }
        return true
    }
    guard let time = step.dropping("wait:").flatMap({ UInt32($0) }) else { return false }
    usleep(time * 1000)
    return true
}

extension String {
    func dropping(_ start: String) -> String? { hasPrefix(start) ? String(dropFirst(start.count)) : nil }
}

// MARK: the layout of the keyboard

func sources(_ property: CFString, _ value: String) -> [TISInputSource] {
    TISCreateInputSourceList([property: value] as CFDictionary, true)?.takeRetainedValue() as? [TISInputSource] ?? []
}

func about(_ source: TISInputSource, _ property: CFString) -> String {
    TISGetInputSourceProperty(source, property).map { Unmanaged<CFString>.fromOpaque($0).takeUnretainedValue() as String } ?? ""
}

/// The layout or input method of this name, made one of the user's if it is not.
/// A method is enabled before what it writes: Korean, and then its keyboard.
func take(_ name: String) {
    guard let one = sources(kTISPropertyInputSourceID, name).first else { fail("no layout is called \(name)") }
    let whole = sources(kTISPropertyBundleID, about(one, kTISPropertyBundleID))
    let methods = whole.filter { about($0, kTISPropertyInputSourceType) == kTISTypeKeyboardInputMethodModeEnabled as String }
    // Every program is told of each time one is taken, and ends what it composes.
    if layout() == name { return }
    var done = (methods + [one]).map { TISEnableInputSource($0) }.last ?? noErr
    for _ in 0..<20 {
        done = TISSelectInputSource(one)
        RunLoop.current.run(until: Date(timeIntervalSinceNow: 0.05))
        if done == noErr && layout() == name { break }
        usleep(250_000)
    }
    if done != noErr || layout() != name {
        fail("\(name) cannot be taken: \(done), it is \(layout()), of \(whole.map { about($0, kTISPropertyInputSourceID) + " " + about($0, kTISPropertyInputSourceType) })")
    }
}

func layout() -> String {
    guard let now = TISCopyCurrentKeyboardInputSource()?.takeRetainedValue(), let name = TISGetInputSourceProperty(now, kTISPropertyInputSourceID) else { return "" }
    return Unmanaged<CFString>.fromOpaque(name).takeUnretainedValue() as String
}

// MARK: the pointer

/// What the system draws the pointer as, in this program or in any other.
func pointer() -> String {
    guard let now = NSCursor.currentSystem else { return "none" }
    let looks = { (one: NSCursor) in "\(one.hotSpot) \(one.image.size)" }
    let known: [(String, NSCursor)] = [("text", .iBeam), ("arrow", .arrow), ("sides", .resizeLeftRight), ("hand", .pointingHand)]
    return known.first { looks($0.1) == looks(now) }?.0 ?? looks(now)
}

/// Go there a little at a time, and say what the pointer was at each stop.
func stroll(_ to: CGPoint, _ stops: Int) -> [String] {
    let from = at
    return (1...stops).map { n in
        let part = CGFloat(n) / CGFloat(stops)
        at = CGPoint(x: from.x + (to.x - from.x) * part, y: from.y + (to.y - from.y) * part)
        point(.mouseMoved)
        usleep(45_000)
        return pointer()
    }
}

// MARK: something in front

/// A window over that place, which takes neither the keyboard nor the front, as
/// what another program shows by itself.
func cover(_ rect: [Double], _ milliseconds: Double) {
    let app = NSApplication.shared
    app.setActivationPolicy(.accessory)
    // The system counts from the bottom of the first screen, and its windows from the top.
    let top = (NSScreen.screens.first?.frame.height ?? 0) - rect[1] - rect[3]
    let window = NSPanel(contentRect: NSRect(x: rect[0], y: top, width: rect[2], height: rect[3]), styleMask: [.borderless, .nonactivatingPanel], backing: .buffered, defer: false)
    window.backgroundColor = .gray
    window.isOpaque = true
    window.level = .floating
    window.orderFrontRegardless()
    RunLoop.current.run(until: Date(timeIntervalSinceNow: milliseconds / 1000))
}

// MARK: Apple events

func letters(_ code: String) -> UInt32 { code.utf8.reduce(0) { $0 << 8 | UInt32($1) } }

/// Ask a program to quit, as the end of the session does, which says why.
func quit(_ pid: pid_t, because why: String) {
    let whom = NSAppleEventDescriptor(processIdentifier: pid)
    let event = NSAppleEventDescriptor(eventClass: letters("aevt"), eventID: letters("quit"), targetDescriptor: whom, returnID: AEReturnID(kAutoGenerateReturnID), transactionID: AETransactionID(kAnyTransactionID))
    event.setAttribute(NSAppleEventDescriptor(typeCode: letters(why)), forKeyword: letters("why?"))
    do { _ = try event.sendEvent(options: [.noReply], timeout: 5) } catch { fail("the event was not sent: \(error)") }
}

switch asked.first {
case "windows": say(windows())
case "named":
    let app = AXUIElementCreateApplication(pid_t(asked[1])!)
    // Or a program that is busy is waited for longer than a check may take.
    AXUIElementSetMessagingTimeout(app, 3)
    var found: [[String: Any]] = []
    named(app, 0, &found)
    say(found)
case "keys": asked.dropFirst().forEach(key)
case "mouse": asked.dropFirst().forEach(mouse)
case "cover": cover(asked[1...4].map { Double($0)! }, Double(asked[5])!)
case "layout": if asked.count > 1 { take(asked[1]) } else { say(layout()) }
case "stroll":
    _ = NSApplication.shared
    say(stroll(CGPoint(x: Double(asked[1])!, y: Double(asked[2])!), Int(asked[3])!))
case "quit": quit(pid_t(asked[1])!, because: asked[2])
// What was dragged last stays there, and the count says whether it is another.
case "dragged":
    let last = NSPasteboard(name: .drag)
    say(["count": last.changeCount, "types": (last.types ?? []).map(\.rawValue)])
case "screen": say(NSScreen.screens.map { box($0.frame) })
default: fail("asked for nothing known")
}
