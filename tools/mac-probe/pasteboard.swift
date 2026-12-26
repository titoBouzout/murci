// Whether what another program put on the clipboard is there once it has ended.
import AppKit

let folder = NSTemporaryDirectory()
for round in 1...40 {
    let before = NSPasteboard.general.changeCount
    let script = Process()
    script.executableURL = URL(fileURLWithPath: "/usr/bin/osascript")
    script.arguments = ["-e", "on run argv", "-e", "set copied to POSIX file (item 1 of argv)", "-e", "tell application \"Finder\" to set the clipboard to copied", "-e", "end run", folder]
    try script.run()
    script.waitUntilExit()
    let started = Date()
    var said = ""
    while Date().timeIntervalSince(started) < 3 {
        let board = NSPasteboard.general
        let items = board.pasteboardItems
        let url = items?.first?.string(forType: .fileURL)
        let now = "count \(board.changeCount - before) items \(items?.count ?? -1) types \(items?.first?.types.map(\.rawValue) ?? []) url \(url ?? "none")"
        if now != said {
            print(round, Int(Date().timeIntervalSince(started) * 1000), "ms", now)
            said = now
        }
        if url != nil { break }
        usleep(1000)
    }
}
