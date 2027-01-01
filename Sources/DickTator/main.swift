import AppKit

let application = NSApplication.shared
let controller = MainActor.assumeIsolated { AppController() }
application.delegate = controller
application.run()
