// Runs terminal-bench.html in a real WKWebView (the engine Hangar's window
// uses on macOS) and prints its JSON result.
//   ../../node_modules/.bin/esbuild terminal-bench.ts --bundle --outdir=dist --loader:.css=css
//   swift webkit-bench.swift
import AppKit
import WebKit

let file = URL(fileURLWithPath: "terminal-bench.html").absoluteURL
// Optional query, e.g. "chunk=16384&panes=1,6".
let query = CommandLine.arguments.count > 1 ? CommandLine.arguments[1] : ""
var parts = URLComponents(url: file, resolvingAgainstBaseURL: true)!
parts.query = query.isEmpty ? nil : query
let page = parts.url!
let app = NSApplication.shared
app.setActivationPolicy(.accessory)
let window = NSWindow(contentRect: NSRect(x: 40, y: 40, width: 1520, height: 900), styleMask: [.titled], backing: .buffered, defer: false)
let view = WKWebView(frame: window.contentView!.bounds)
window.contentView!.addSubview(view)
window.orderFrontRegardless()
view.loadFileURL(page, allowingReadAccessTo: file.deletingLastPathComponent())

let deadline = Date().addingTimeInterval(600)
Timer.scheduledTimer(withTimeInterval: 1, repeats: true) { _ in
    view.evaluateJavaScript("JSON.stringify(window.__bench || null)") { value, _ in
        if let text = value as? String, text != "null" {
            print(text)
            exit(0)
        }
        if Date() > deadline {
            print("{\"error\":\"timeout\"}")
            exit(1)
        }
    }
}
app.run()
