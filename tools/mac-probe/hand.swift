// What `probe.sh` sees and touches with.
import AppKit
import ApplicationServices

let asked = CommandLine.arguments
let pid = asked.count > 2 ? pid_t(asked[2]) ?? 0 : 0

func windows() -> [[String: Any]] {
    let all = CGWindowListCopyWindowInfo([.optionAll], kCGNullWindowID) as? [[String: Any]] ?? []
    return all.filter { ($0[kCGWindowOwnerPID as String] as? pid_t) == pid }
}

func attribute(_ element: AXUIElement, _ name: String) -> AnyObject? {
    var value: AnyObject?
    AXUIElementCopyAttributeValue(element, name as CFString, &value)
    return value
}

func printNames(_ element: AXUIElement, _ depth: Int) {
    let said = [kAXRoleAttribute, kAXTitleAttribute, kAXDescriptionAttribute, kAXValueAttribute]
        .map { attribute(element, $0).map { "\($0)" } ?? "-" }
    var origin = CGPoint.zero
    if let place = attribute(element, kAXPositionAttribute) {
        AXValueGetValue(place as! AXValue, .cgPoint, &origin)
    }
    print(String(repeating: "  ", count: depth) + said.joined(separator: " | ") + " @\(Int(origin.x)),\(Int(origin.y))")
    guard depth < 6, let children = attribute(element, kAXChildrenAttribute) as? [AXUIElement] else { return }
    children.forEach { printNames($0, depth + 1) }
}

func press(_ key: CGKeyCode, _ flags: CGEventFlags = [], text: String? = nil) {
    for isDown in [true, false] {
        guard let event = CGEvent(keyboardEventSource: nil, virtualKey: key, keyDown: isDown) else { return }
        event.flags = flags
        if let text { event.keyboardSetUnicodeString(stringLength: text.utf16.count, unicodeString: Array(text.utf16)) }
        event.post(tap: .cghidEventTap)
        usleep(30_000)
    }
}

switch asked[1] {
case "allowed":
    print("accessibility \(AXIsProcessTrusted()), posting \(CGPreflightPostEventAccess()), screen \(CGPreflightScreenCaptureAccess())")
    NSScreen.screens.forEach { print("screen \($0.frame) scale \($0.backingScaleFactor)") }
case "windows":
    windows().forEach { print($0) }
case "names":
    let app = AXUIElementCreateApplication(pid)
    printNames(app, 0)
    // The first question is what has AccessKit answer at all.
    sleep(2)
    print("again")
    printNames(app, 0)
case "click":
    let bounds = windows().compactMap { CGRect(dictionaryRepresentation: $0[kCGWindowBounds as String] as! CFDictionary) }
    guard let window = bounds.max(by: { $0.width * $0.height < $1.width * $1.height }) else { print("no window"); exit(1) }
    let at = CGPoint(x: window.midX, y: window.midY)
    for kind in [CGEventType.mouseMoved, .leftMouseDown, .leftMouseUp] {
        CGEvent(mouseEventSource: nil, mouseType: kind, mouseCursorPosition: at, mouseButton: .left)?.post(tap: .cghidEventTap)
        usleep(100_000)
    }
    print("clicked \(at), the pointer is at \(CGEvent(source: nil)?.location ?? .zero)")
case "type":
    asked[2].forEach { press(0, text: String($0)) }
case "save":
    press(1, .maskCommand)
default:
    print("asked for nothing known")
    exit(2)
}
