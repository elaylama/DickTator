import AppKit
import Core
import ScreenCaptureKit
import SwiftUI

private final class PendingAudioInput: StudioInput {
  let pending = DispatchSemaphore(value: 0)
  let answer = DispatchSemaphore(value: 0)
  let closed = DispatchSemaphore(value: 0)
  func prepare() {
    pending.signal()
    precondition(answer.wait(timeout: .now() + 10) == .success)
  }
  func activate() { fatalError("Cancelled audio input started") }
  func attach(_ session: StudioSession) { fatalError("Cancelled audio input attached") }
  func check() {}
  func stop() { closed.signal() }
}

/// Only this test process changes its appearance. Capture its own views, never the desktop.
@main @MainActor struct OverlayCheck {
  static let output: URL = {
    let root = URL(fileURLWithPath: ".build/ui/pulse", isDirectory: true)
    return InterfaceLanguage.current == .english ? root.appendingPathComponent("en", isDirectory: true) : root
  }()
  static func wait(_ d: Double = 0.1) { RunLoop.main.run(until: Date().addingTimeInterval(d)) }

  // NSView.cacheDisplay omits any layers below a live glass surface. The
  // optional on-screen check reads only this test process's own window, by
  // PID and window number. Never select a display, desktop or another app.
  static var composited: Bool { CommandLine.arguments.contains("--window-materials") }

  @available(macOS 14.4, *)
  static func captureWindow(_ view: NSView, _ name: String) throws -> NSBitmapImageRep {
    guard let window = view.window else { fatalError("Missing host \(name)") }
    let show = !window.isVisible
    if show {
      window.animationBehavior = .none
      window.ignoresMouseEvents = true
      window.center()
      window.orderBack(nil)
    }
    defer { if show { window.orderOut(nil) } }
    wait(0.18)
    let number = CGWindowID(window.windowNumber)
    let size = view.convertToBacking(view.bounds).size
    var outputImage: NSBitmapImageRep?
    var failure: Error?
    let task = Task { @MainActor in
      do {
        let own = try await SCShareableContent.currentProcess
        guard let target = own.windows.first(where: {
          $0.windowID == number && $0.owningApplication?.processID == getpid()
        }) else { throw CocoaError(.fileNoSuchFile) }
        let filter = SCContentFilter(desktopIndependentWindow: target)
        let config = SCStreamConfiguration()
        config.width = Int(size.width.rounded())
        config.height = Int(size.height.rounded())
        config.ignoreShadowsSingleWindow = true
        config.showsCursor = false
        let cg = try await SCScreenshotManager.captureImage(contentFilter: filter, configuration: config)
        outputImage = NSBitmapImageRep(cgImage: cg)
      } catch { failure = error }
    }
    let until = Date().addingTimeInterval(5)
    while outputImage == nil && failure == nil && Date() < until { wait(0.02) }
    task.cancel()
    if let failure { throw failure }
    guard let rep = outputImage else { fatalError("Missing composited image \(name)") }
    rep.size = view.bounds.size
    return rep
  }

  @discardableResult
  static func capture(_ view: NSView, _ name: String) throws -> NSBitmapImageRep {
    view.layoutSubtreeIfNeeded()
    view.displayIfNeeded()
    let rep: NSBitmapImageRep
    if composited, #available(macOS 14.4, *) {
      rep = try captureWindow(view, name)
    } else {
      guard let bitmap = view.bitmapImageRepForCachingDisplay(in: view.bounds)
      else { fatalError("Missing bitmap: \(name)") }
      view.cacheDisplay(in: view.bounds, to: bitmap)
      rep = bitmap
    }
    guard let image = rep.representation(using: .png, properties: [:]) else { fatalError(name) }
    try image.write(to: output.appendingPathComponent(name + ".png"))
    return rep
  }

  @discardableResult
  static func render<V: View>(
    _ view: V, _ name: String, _ width: CGFloat,
    _ height: CGFloat? = nil, focusInput: Bool = false
  ) throws -> NSBitmapImageRep {
    let host = NSHostingView(rootView: view.environment(\.liveMaterials, composited))
    let size = NSSize(width: width, height: height ?? host.fittingSize.height)
    let window = NSWindow(
      contentRect: .init(origin: .zero, size: size), styleMask: .borderless,
      backing: .buffered, defer: false)
    window.isReleasedWhenClosed = false
    window.backgroundColor = PulsePalette.window
    window.appearance = NSApp.appearance
    window.contentView = host
    host.frame.size = size
    wait(0.06)
    if focusInput {
      // Traverse this offscreen window only. No global keyboard event or foreground activation.
      func editor(in node: NSView) -> NSView? {
        if node is NSTextView || node is NSTextField { return node }
        for child in node.subviews {
          if let input = editor(in: child) { return input }
        }
        return nil
      }
      guard let input = editor(in: host), window.makeFirstResponder(input)
      else { fatalError("Missing test editor: \(name)") }
      wait(0.18)
      precondition(window.firstResponder is NSTextView || window.firstResponder === input)
    }
    let rep = try capture(host, name)
    window.close()
    return rep
  }

  static func contrast(_ scheme: ColorScheme, _ name: String) throws {
    let p = PulsePalette(scheme)
    func luminance(_ color: NSColor) -> Double {
      let rgb = color.usingColorSpace(.sRGB)!
      func linear(_ v: CGFloat) -> Double {
        v <= 0.04045 ? v / 12.92 : pow((v + 0.055) / 1.055, 2.4)
      }
      return 0.2126 * linear(rgb.redComponent) + 0.7152 * linear(rgb.greenComponent) + 0.0722
        * linear(rgb.blueComponent)
    }
    var pairs = [
      (p.ink, p.surface), (p.accent, p.surface), (p.mint, p.surface), (p.warning, p.surface),
      (p.onAccent, p.accent), (p.secondary, p.surface), (p.secondary, p.field),
    ].map { (NSColor($0.0), NSColor($0.1)) }
    // Sample actual fills after SwiftUI composites the normal, hovered, pressed and disabled states.
    let buttons = VStack(spacing: 0) {
      ForEach([false, true], id: \.self) { primary in
        HStack(spacing: 0) {
          ForEach(0..<4) { state in
            Text(primary ? tr("Готово", "Done") : tr("Настроить", "Set up"))
              .modifier(
                PulseButtonFace(
                  primary: primary, compact: false,
                  pressed: state == 2, hovering: state == 1 || state == 2)
              )
              .disabled(state == 3)
              .frame(width: 116, height: 46)
          }
        }
      }
    }.background(p.surface)
    let samples = try render(buttons, name + "-buttons", 464, 92)
    let scale = samples.pixelsWide / 464
    for row in 0..<2 {
      var previous: NSColor?
      for column in 0..<4 {
        let fill = samples.colorAt(x: (116 * column + 14) * scale, y: (46 * row + 23) * scale)!
        let text = column == 3 ? p.secondary : (row == 0 ? p.accent : p.onAccent)
        pairs.append((NSColor(text), fill))
        precondition(fill != previous, "state \(row),\(column) sampled \(fill)")
        previous = fill
      }
    }
    let ratios = pairs.map { a, b in
      let x = luminance(a)
      let y = luminance(b)
      return (max(x, y) + 0.05) / (min(x, y) + 0.05)
    }
    print(scheme, "contrast", ratios.map { String(format: "%.2f", $0) })
    precondition(ratios.allSatisfy { $0 >= 4.5 })
  }

  static func checkMenu() {
    let status = WelcomeStatus()
    let name = "DickTator.UI." + UUID().uuidString
    let defaults = UserDefaults(suiteName: name)!
    defer { defaults.removePersistentDomain(forName: name) }
    let settings = SettingsStore(defaults)
    precondition(settings.language == .automatic)
    let controller = MenuBarController(settings, status: status)
    var checks = 0
    controller.checkUpdates = { checks += 1 }
    let menu = NSMenu()
    menu.autoenablesItems = false
    for phase in [PulseStatus.ready, .connecting, .listening, .processing, .manual] {
      status.phase = phase
      controller.menuNeedsUpdate(menu)
      guard let updates = menu.item(withTitle: tr("Проверить обновления…", "Check for Updates…")) else {
        fatalError("Missing update action")
      }
      precondition(updates.isEnabled == !phase.busy)
      if phase == .ready {
        menu.performActionForItem(at: menu.index(of: updates))
        precondition(checks == 1)
      }
      let insertion = menu.item(withTitle: tr("Вставлять автоматически", "Insert Automatically"))!
      precondition(insertion.isEnabled == !phase.busy)
      precondition((insertion.state == .on) == settings.automaticInsertion)
      if phase == .ready {
        menu.performActionForItem(at: menu.index(of: insertion))
        precondition(!settings.automaticInsertion && !SettingsStore(defaults).automaticInsertion)
      }
      let choices = menu.items.filter { $0.submenu != nil }
      precondition(choices.count == 3 && choices.allSatisfy { $0.isEnabled == !phase.busy })
      let speech = InterfaceLanguage.current == .russian
        ? ["Авто", "Русский", "Английский"] : ["Auto", "Russian", "English"]
      precondition(choices[0].title.hasPrefix(tr("Язык диктовки", "Dictation Language")))
      precondition(choices[0].submenu?.items.map(\.title) == speech)
      for (choice, value) in zip(
        choices, [settings.language.rawValue, settings.shortcut.rawValue, settings.device])
      {
        let selected = choice.submenu!.items.filter { $0.state == .on }
        precondition(selected.count == 1 && selected.first?.representedObject as? String == value)
      }
    }
    status.phase = .ready
    controller.menuNeedsUpdate(menu)
    let studioTitle = InterfaceLanguage.current == .russian ? "Открыть студию" : "Open Studio"
    for language in Language.explicit + [.automatic] {
      let speechMenu = menu.items.compactMap(\.submenu).first!
      speechMenu.performActionForItem(at: speechMenu.indexOfItem(withRepresentedObject: language.rawValue))
      precondition(settings.language == language && SettingsStore(defaults).language == language)
      controller.menuNeedsUpdate(menu)
      precondition(menu.item(withTitle: studioTitle) != nil)
      let selected = menu.items.compactMap(\.submenu).first?.items.first { $0.state == .on }
      precondition(selected?.title == language.name)
    }
    // The background activity may keep exactly the same title across a
    // microphone transition. Check the image AppKit actually receives.
    controller.activity = tr("Файлы · Распознаю…", "Files · Transcribing…")
    controller.activityPage = .file
    controller.refreshStatus()
    precondition(controller.statusImage === PulseArt.menu)
    status.phase = .connecting
    controller.refreshStatus()
    precondition(controller.statusImage === PulseArt.menu)
    status.phase = .listening
    controller.refreshStatus()
    precondition(controller.statusImage != nil && controller.statusImage !== PulseArt.menu)
    controller.activity = tr("Перевод · Перевожу…", "Translation · Translating…")
    controller.activityPage = .text
    controller.refreshStatus()
    precondition(controller.statusImage !== PulseArt.menu)
    status.phase = .processing
    controller.refreshStatus()
    precondition(controller.statusImage === PulseArt.menu)
    controller.activityPage = .record
    controller.refreshStatus()
    precondition(controller.statusImage === PulseArt.menu)
    controller.canPause = true
    controller.refreshStatus()
    let red = controller.statusImage
    precondition(red != nil && red !== PulseArt.menu)
    controller.paused = true
    controller.refreshStatus()
    precondition(controller.statusImage != nil && controller.statusImage !== red)
    controller.paused = false
    print("Menu microphone during file recognition and translation, recording and pause OK")
    controller.activity = tr("Подключаю…", "Connecting…")
    controller.canPause = false
    controller.menuNeedsUpdate(menu)
    precondition(controller.statusImage === PulseArt.menu)
    var routed = [String]()
    controller.showSetup = { routed.append("dictation") }
    controller.showStudio = { routed.append("studio") }
    for title in [tr("Открыть диктовку", "Open Dictation"), tr("Открыть студию", "Open Studio")] {
      guard let item = menu.item(withTitle: title), item.isEnabled else { fatalError(title) }
      menu.performActionForItem(at: menu.index(of: item))
    }
    precondition(routed == ["dictation", "studio"])
    precondition(menu.item(withTitle: tr("Пауза", "Pause")) == nil)
    precondition(menu.item(withTitle: tr("Остановить запись", "Stop Recording")) != nil)
    controller.canPause = true
    controller.menuNeedsUpdate(menu)
    precondition(menu.item(withTitle: tr("Пауза", "Pause")) != nil)
    controller.paused = true
    controller.menuNeedsUpdate(menu)
    precondition(menu.item(withTitle: tr("Продолжить", "Resume")) != nil)
    // Keep the visible activity text identical while switching jobs. The
    // stop action must follow the job, even while it is still connecting.
    let record = tr("Остановить запись", "Stop Recording")
    let captions = tr("Остановить субтитры", "Stop Captions")
    let cancel = tr("Отменить обработку", "Cancel Processing")
    let stopTitles = [record, captions, cancel]
    var stops = 0
    controller.stopStudio = { stops += 1 }
    controller.paused = false
    for (page, expected) in [(StudioPage.record, record), (.live, captions), (.file, cancel), (.text, cancel)] {
      controller.activityPage = page
      controller.menuNeedsUpdate(menu)
      let actions = menu.items.filter { stopTitles.contains($0.title) }
      precondition(actions.map(\.title) == [expected] && actions[0].isEnabled)
      precondition((menu.item(withTitle: tr("Пауза", "Pause")) != nil) == page.streams)
      menu.performActionForItem(at: menu.index(of: actions[0]))
    }
    precondition(stops == 4)
    var pauses = 0
    controller.pauseStudio = { pauses += 1 }
    controller.activityPage = .live
    controller.menuNeedsUpdate(menu)
    let pauseIndex = menu.indexOfItem(withTitle: tr("Пауза", "Pause"))
    let stopIndex = menu.indexOfItem(withTitle: captions)
    precondition(pauseIndex >= 0 && stopIndex >= 0)
    menu.performActionForItem(at: pauseIndex)
    controller.paused = true
    menu.performActionForItem(at: pauseIndex)
    controller.paused = false
    // The menu stays open as captions finish, a queued file becomes the
    // current job, and a new caption session starts on the same page.
    for page in [StudioPage.file, .live] {
      controller.activityPage = page
      menu.performActionForItem(at: stopIndex)
      menu.performActionForItem(at: pauseIndex)
    }
    precondition(pauses == 1 && stops == 4)
    controller.activity = nil
    controller.activityPage = nil
    controller.menuNeedsUpdate(menu)
    precondition(!menu.items.contains { stopTitles.contains($0.title) })
    print("Menu selections, stream controls and processing cancellation OK")
  }

  // No device access. Make two one-second PCM tracks and seek in a
  // filtered timeline without playing either of them.
  static func checkLocator(_ files: StudioJob, temp: URL) throws {
    let folder = temp.appendingPathComponent("Timeline")
    try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
    var wave = Data("RIFF$\u{7d}\0\0WAVEfmt \u{10}\0\0\0\u{1}\0\u{1}\0".utf8)
    wave.append(contentsOf: [0x80, 0x3e, 0, 0, 0, 0x7d, 0, 0, 2, 0, 16, 0])
    wave.append(Data("data\0\u{7d}\0\0".utf8))
    precondition(wave.count == 44)
    wave.append(Data(count: 32000))
    for i in 1...2 {
      try wave.write(to: folder.appendingPathComponent("track-0\(i).wav"))
    }
    let manifest = folder.appendingPathComponent("session.dicktator")
    let cues = (0..<900).map { i in
      let name = i % 2 == 0 ? "Левая" : "Правая"
      return """
      {"track":\(i % 2),"start":\(i),"end":\(i + 1),"original":"\(name) \(i)","translated":""}
      """
    }.joined(separator: ",")
    try """
    {"version":1,"audio":true,"duration_ms":1000,"tracks":[
      {"name":"A","language":"ru"},{"name":"B","language":"ru"}],"cues":[\(cues)]}
    """.write(to: manifest, atomically: true, encoding: .utf8)
    files.selectAudio(manifest)
    files.start()
    let until = Date().addingTimeInterval(15)
    while files.running && Date() < until { wait(0.05) }
    precondition(files.reviewable && files.expanded && files.history.count == 900, files.error)
    files.seek(800)
    precondition(files.locate() == 800 && files.positionMs == 800 && !files.playing)
    files.isolate(1)
    precondition(files.locatedRow == nil)
    files.seek(1_000)
    files.query = "правая"
    precondition(files.searchPending && files.locate() == nil)
    while files.searchPending && Date() < until { wait(0.02) }
    precondition(files.matches?.count == 450 && files.locate() == 449)
    files.isolate(0)
    precondition(files.locate() == nil && files.noMatchOnTrack)
    files.isolate(-1)
    precondition(!files.noMatchOnTrack && files.locate() == 449)
    precondition(files.query == "правая" && files.positionMs == 1000 && !files.playing)
    files.editVisible(at: files.locatedRow!)
    precondition(files.editing == 899 && files.draft?.original == "Правая 899")
    files.endEditing()
    files.suspend()
    precondition(files.locatedRow == nil && files.history.isEmpty && files.matches == nil)
    print("Located and edited the correct row across 900 cues, two tracks and a search filter")
  }

  static func checkLargeTranscript(_ files: StudioJob, temp: URL) throws {
    let input = temp.appendingPathComponent("Large.srt")
    var source = ""
    for i in 0..<50_000 {
      let time = String(format: "%02d:%02d:%02d", i / 3600, i / 60 % 60, i % 60)
      source += "\(i + 1)\n\(time),010 --> \(time),501\nРеплика \(i + 1)\n\n"
    }
    try source.write(to: input, atomically: true, encoding: .utf8)
    files.selectAudio(input)
    files.translate = false
    files.language = .russian
    files.start()
    let until = Date().addingTimeInterval(30)
    while files.running && Date() < until { wait(0.05) }
    precondition(files.history.count == 50_000 && files.error.isEmpty, files.error)
    files.expand()
    files.query = "реплика 50000"
    while files.matches == nil && Date() < until { wait(0.02) }
    precondition(files.matches == [49_999])
    files.editVisible(at: 0)
    files.update(\.original, value: "Последняя строка")
    files.suspend()
    precondition(files.history.isEmpty && files.hasSuspendedEdits)
    files.resume()
    precondition(files.editing == 49_999 && files.draft?.original == "Последняя строка")
    files.persistCorrections(to: temp)
    while files.saving && Date() < until { wait(0.05) }
    precondition(files.corrections.isEmpty && files.matches == nil)
    let folder = URL(fileURLWithPath: files.snapshot.folder!)
    let copy = try String(contentsOf: folder.appendingPathComponent("transcript.srt"), encoding: .utf8)
    precondition(copy == source.replacingOccurrences(of: "Реплика 50000", with: "Последняя строка"))
    let untouched = try String(contentsOf: input, encoding: .utf8)
    precondition(untouched == source)
    files.suspend()
    print("50,000 subtitles · last cue found, edited and saved without changing any timing")
  }

  static func checkPendingAudio(_ defaults: UserDefaults, _ temp: URL) {
    let first = PendingAudioInput(), second = PendingAudioInput()
    var devices = [first, second]
    let job = StudioJob(.record, preferences: defaults, resources: temp) {
      let device = devices.removeFirst()
      return StudioCapture { source, i in
        precondition(source == .system && i == 0)
        return device
      }
    }
    job.output = temp.appendingPathComponent("cancelled")
    job.setSource(nil, index: 0)
    job.setSource(.system, index: 1)
    job.start()
    precondition(first.pending.wait(timeout: .now() + 5) == .success)
    precondition(job.preparingAudio && job.preparationHint != nil && !job.capturing)
    job.stop()
    precondition(!job.running && !job.stopping && job.preparationHint == nil)
    // A canceled hardware call can still be waiting for macOS. Repeated
    // clicks must neither enter that driver nor queue work for later.
    for _ in 0..<20 {
      job.start()
      precondition(!job.running && job.feedback == StudioCaptureIssue.busy.message)
    }
    precondition(devices.count == 1)
    first.answer.signal()
    precondition(first.closed.wait(timeout: .now() + 5) == .success)
    // Keep the old completion on the main queue until a new request owns the job.
    let limit = DispatchTime.now() + 3
    while (try? StudioCapture.checkAvailable([.system])) == nil && DispatchTime.now() < limit {
      Thread.sleep(forTimeInterval: 0.001)
    }
    job.start()
    precondition(second.pending.wait(timeout: .now() + 5) == .success)
    wait(0.05)
    precondition(job.preparingAudio && !job.capturing && job.error.isEmpty)
    job.suspend()
    precondition(!job.running && !job.stopping)
    second.answer.signal()
    precondition(second.closed.wait(timeout: .now() + 5) == .success)
    wait(0.05)
    precondition(!job.running && job.error.isEmpty && !job.capturing)
    precondition(!FileManager.default.fileExists(atPath: job.output.path))
    print("Pending audio consent · 20 busy retries, late response and suspend left no recording")
  }

  // Exercise the native shortcut with an offscreen window. No key event is
  // posted to the system and these simulated jobs never open a device.
  static func checkTransportShortcut(_ defaults: UserDefaults) {
    for page in [StudioPage.record, .live, .file, .text] {
      let job = StudioJob(page, preferences: defaults)
      job.canStart = { fatalError("Restarted a running job") }
      job.running = true
      let host = NSHostingController(rootView: StudioDesk(job: job))
      let window = StudioWindow(contentViewController: host)
      window.isReleasedWhenClosed = false
      window.setContentSize(StudioView.ideal)
      defer { window.close() }
      wait()
      func press(repeated: Bool) {
        let key = NSEvent.keyEvent(
          with: .keyDown, location: .zero, modifierFlags: .command,
          timestamp: ProcessInfo.processInfo.systemUptime, windowNumber: window.windowNumber,
          context: nil, characters: "\r", charactersIgnoringModifiers: "\r",
          isARepeat: repeated, keyCode: 36)!
        precondition(window.performKeyEquivalent(with: key), "Missing ⌘Return for \(page)")
        wait()
      }
      press(repeated: true)
      precondition(!job.stopping, "Auto-repeat stopped \(page)")
      press(repeated: false)
      precondition(job.stopping, "Unable to stop \(page)")
    }
    print("Studio shortcuts OK · ⌘Return stops all four jobs on a fresh press only")
  }

  static func checkEditedLanguage(_ preferences: UserDefaults, _ resources: URL) throws {
    let manifest = resources.appendingPathComponent("Bilingual.dicktator")
    let project = """
    {"version":2,"audio":false,"duration_ms":2000,"tracks":[{"name":"Player","language":"auto"}],
     "cues":[{"track":0,"start":0,"end":850,"language":"ru","original":"The weather is nice today.","translated":""},
             {"track":0,"start":905,"end":1900,"language":"ru","original":"Привет","translated":"Hi there!"}]}
    """
    try project.write(to: manifest, atomically: true, encoding: .utf8)
    let job = StudioJob(.file, preferences: preferences, resources: resources)
    job.selectAudio(manifest)
    job.start()
    let deadline = Date().addingTimeInterval(30)
    while job.running && Date() < deadline { wait(0.01) }
    precondition(job.history.count == 2 && job.error.isEmpty, job.error)
    job.edit(at: 0)
    job.correctLanguage(.english, at: 0)
    job.suspend()
    precondition(job.hasSuspendedEdits && job.history.isEmpty && job.draft == nil)
    job.resume()
    precondition(job.draft?.language == "en" && job.history[0].language == "ru")
    job.translateGaps()
    while job.translationProgress != nil && Date() < deadline { wait(0.02) }
    precondition(job.error.isEmpty && job.draft?.translated.lowercased().contains("погод") == true, job.error)
    precondition(job.draft?.language == "en" && job.corrections.count == 1)
    job.persistCorrections(to: resources)
    while job.saving && Date() < deadline { wait(0.01) }
    precondition(job.error.isEmpty && job.corrections.isEmpty && job.history[0].language == "en", job.error)
    guard let path = job.snapshot.folder else { fatalError("Missing bilingual copy") }
    let folder = URL(fileURLWithPath: path)
    let copy = StudioConfig(mode: "file", tracks: job.tracks, translate: false,
                            input: folder.appendingPathComponent("session.dicktator").path)
    let reopened = try StudioSession(copy, resources: resources).cues()
    let original = try String(contentsOf: manifest, encoding: .utf8)
    precondition(original == project && reopened == job.history)
    for ext in ["txt", "srt", "vtt"] {
      let en = try String(contentsOf: folder.appendingPathComponent("en." + ext), encoding: .utf8)
      let ru = try String(contentsOf: folder.appendingPathComponent("ru." + ext), encoding: .utf8)
      precondition(en.contains("weather") && en.contains("Hi there!") && !en.contains("Привет"))
      precondition(ru.lowercased().contains("погод") && ru.contains("Привет") && !ru.contains("weather"))
    }
    print("Corrected Auto cue · suspended draft, translation, saved copy and RU/EN exports OK")
  }

  static func checkJobs() throws {
    let name = "DickTator.Jobs." + UUID().uuidString
    let defaults = UserDefaults(suiteName: name)!
    let manager = FileManager.default
    let temp = manager.temporaryDirectory.appendingPathComponent(name)
    try manager.createDirectory(at: temp, withIntermediateDirectories: true)
    defer {
      defaults.removePersistentDomain(forName: name)
      try? manager.removeItem(at: temp)
    }
    try manager.createSymbolicLink(at: temp.appendingPathComponent("Translations"),
                                 withDestinationURL: URL(fileURLWithPath: "Vendor/Models"))
    try manager.createSymbolicLink(at: temp.appendingPathComponent("Models"),
                                 withDestinationURL: URL(fileURLWithPath: ".build/Models"))
    checkTransportShortcut(defaults)
    checkPendingAudio(defaults, temp)
    try checkEditedLanguage(defaults, temp)
    let job = StudioJob(.text, preferences: defaults, resources: temp)
    let setup = StudioJob(.record, preferences: defaults, resources: temp)
    setup.mix(index: 0, percent: 50, muted: true)
    precondition(setup.activity == tr("Всё заглушено", "All tracks muted"))
    setup.setSource(.system, index: 1)
    setup.mix(index: 1, percent: 125, muted: false)
    precondition(setup.initialGain == [0, 125])
    setup.setSource(nil, index: 0)
    precondition(setup.initialGain == [125])
    setup.setSource(.microphone(""), index: 0)
    precondition(setup.initialGain == [100, 125])
    precondition(job.initialGain.isEmpty)
    job.input = "Hello from a desktop test!"
    precondition(job.automaticLanguage && job.language == .english)
    job.input = "Сегодня хорошая погода."
    precondition(job.language == .russian)
    job.swap()
    precondition(!job.automaticLanguage && job.language == .english)
    job.input = "Это русский текст."
    precondition(job.language == .english)
    job.automaticLanguage = true
    precondition(job.language == .russian)
    job.input = ""
    func finish() {
      let deadline = Date().addingTimeInterval(60)
      while job.running && Date() < deadline { wait(0.05) }
      precondition(!job.running && !job.stopping && job.error.isEmpty, job.error)
    }
    var activities = [String]()
    job.stateChanged = { [weak job] in if let job { activities.append(job.activity) } }
    job.start()
    precondition(!job.error.isEmpty && !job.running)
    job.input = "Сегодня хорошая погода."
    job.start()
    precondition(job.running && !job.capturing)
    finish()
    precondition(job.history.count == 1 && job.history[0].translated.lowercased().contains("weather"))
    precondition(activities.first == tr("Подготовка…", "Preparing…") && activities.last == tr("Готово", "Done"))
    let board = NSPasteboard.withUniqueName()
    defer { board.releaseGlobally() }
    job.copy(translated: true, board: board)
    precondition(board.string(forType: .string)?.lowercased().contains("weather") == true)
    job.swap()
    precondition(!job.hasResult && job.input.lowercased().contains("weather"))
    job.start()
    finish()
    precondition(job.history.first?.translated.lowercased().contains("погод") == true)
    job.suspend()
    precondition(job.input.isEmpty && job.history.isEmpty && job.snapshot == StudioSnapshot())
    job.input = String(repeating: "Nice weather.\n", count: 30)
    job.start()
    job.suspend()
    finish()
    precondition(job.input.isEmpty && job.history.isEmpty && job.snapshot == StudioSnapshot())
    let files = StudioJob(.file, preferences: defaults, resources: temp)
    files.selectAudio(temp.appendingPathComponent("sample.txt"))
    precondition(files.file == nil && !files.error.isEmpty)
    files.selectAudio(temp.appendingPathComponent("Проверка.MP3"))
    precondition(files.file != nil && files.error.isEmpty)
    files.suspend()
    precondition(files.file == nil)
    let fromWindows = ProcessInfo.processInfo.environment["DICKTATOR_TEST_PROJECT"]
    let manifest = temp.appendingPathComponent("session.dicktator")
    let synthetic = """
    {"version":1,"audio":false,"duration_ms":4100,"tracks":[
      {"name":"Микрофон","language":"ru"},{"name":"Player","language":"en"}],
      "cues":[{"track":0,"start":40,"end":650,"original":"Привет","translated":"Hello"},
              {"track":1,"start":2000,"end":3800,"original":"Good weather","translated":"Хорошая погода"}]}
    """
    try synthetic.write(to: manifest, atomically: true, encoding: .utf8)
    files.selectAudio(fromWindows.map { URL(fileURLWithPath: $0) } ?? manifest)
    precondition(files.isProject)
    files.start()
    let deadline = Date().addingTimeInterval(10)
    while files.running && Date() < deadline { wait(0.05) }
    precondition(files.expanded && files.tracks.count == 2 && files.error.isEmpty, files.error)
    precondition(files.reviewable == (fromWindows != nil))
    let total = files.history.count
    files.query = "Неверное слово"
    files.query = "WeAtHeR"
    while files.matches == nil && Date() < deadline { wait(0.05) }
    precondition(files.matches?.count == 1 && files.history.count == total)
    let cue = files.history[files.matches![0]]
    files.editVisible(at: 0)
    let entry = files.editing!
    precondition(files.history[entry] == cue && files.draft?.index == entry)
    files.update(\.original, value: "Проверка правок")
    files.edit(at: (entry + 1) % total)
    precondition(files.corrections.count == 1)
    files.edit(at: entry)
    precondition(files.draft?.original == "Проверка правок")
    files.resetPhrase()
    precondition(files.corrections.isEmpty)
    if fromWindows == nil {
      files.translateGaps()
      precondition(files.translationProgress == nil && !files.error.isEmpty)
      files.edit(at: 0)
      files.update(\.translated, value: "Manual translation")
      files.edit(at: entry)
      files.update(\.original, value: "The weather is nice today.")
      files.update(\.translated, value: "")
      files.translateGaps()
      precondition(files.translationProgress != nil)
      files.translateGaps() // cancel before polling, then immediately retry
      precondition(files.translationProgress == nil && files.draft?.translated == "")
      files.translateGaps()
      let until = Date().addingTimeInterval(20)
      while files.translationProgress != nil && Date() < until { wait(0.04) }
      precondition(files.draft?.translated.lowercased().contains("погод") == true, files.error)
      precondition(files.corrections[0]?.translated == "Manual translation")
      precondition(files.history[entry] == cue && files.snapshot.revision == nil)
      print("Translation of gaps, cancellation and manual drafts OK")
      files.update(\.translated, value: "Прогноз погоды")
      // Passing a file as a directory must leave all drafts intact for retry.
      files.persistCorrections(to: manifest)
      files.suspend()
      while files.saving && Date() < until { wait(0.05) }
      precondition(files.history.isEmpty && files.error.isEmpty && files.hasSuspendedEdits)
      files.resume()
      precondition(files.corrections[0]?.translated == "Manual translation")
      precondition(!files.error.isEmpty && files.editing == entry && !files.confirmed)
      precondition(files.history[entry] == cue && files.draft?.translated == "Прогноз погоды")
      files.persistCorrections(to: temp)
      while files.saving && Date() < until { wait(0.05) }
      precondition(files.confirmed && files.corrections.isEmpty)
      precondition(files.history[entry].translated == "Прогноз погоды")
      precondition(files.snapshot.revision != nil && files.snapshot.folder != temp.path)
      precondition(files.query.isEmpty && files.matches == nil)
      let unchanged = try String(contentsOf: manifest, encoding: .utf8)
      precondition(unchanged == synthetic)
    }
    if fromWindows != nil {
      files.isolate(cue.track)
      files.seek(cue.start)
      precondition(files.solo == cue.track && files.positionMs == cue.start)
    }
    files.query = "погод"
    files.edit(at: 0)
    let originalContents = try Data(contentsOf: files.file!)
    let previousFiles = try FileManager.default.contentsOfDirectory(atPath: temp.path).sorted()
    let position = files.positionMs, solo = files.solo
    files.update(\.original, value: "Keep only in memory")
    files.update(\.translated, value: "")
    files.translateGaps()
    precondition(files.translationProgress != nil)
    files.suspend()
    files.suspend()
    wait(0.25)
    precondition(files.translationProgress == nil)
    precondition(files.history.isEmpty && files.matches == nil && files.query.isEmpty && !files.expanded)
    precondition(files.corrections.isEmpty && files.editing == nil)
    precondition(files.file == nil && files.tracks.isEmpty && files.waveform.isEmpty && files.hasSuspendedEdits)
    files.resume()
    files.resume()
    let untouched = try Data(contentsOf: files.file!)
    let afterWake = try FileManager.default.contentsOfDirectory(atPath: temp.path).sorted()
    precondition(untouched == originalContents && previousFiles == afterWake)
    precondition(files.draft?.original == "Keep only in memory" && files.draft?.translated == "")
    precondition(files.query == "погод" && files.history.count == total && files.expanded)
    precondition(files.solo == solo && files.positionMs == position && !files.playing && !files.hasSuspendedEdits)
    files.endEditing()
    files.suspend()
    precondition(!files.hasSuspendedEdits && files.history.isEmpty)
    print("Private RAM draft, duplicate sleep, cancelled suggestions and playback position OK · \(total) phrases")
    let duplicates = temp.appendingPathComponent("duplicates.dicktator")
    let repeated = """
    {"version":1,"audio":false,"duration_ms":4000,"tracks":[{"name":"Player","language":"en"}],
      "cues":[{"track":0,"start":0,"end":400,"original":"Begin","translated":"Начало"},
              {"track":0,"start":1000,"end":3500,"original":"Same","translated":"Повтор"},
              {"track":0,"start":1000,"end":3500,"original":"Same","translated":"Повтор"}]}
    """
    try repeated.write(to: duplicates, atomically: true, encoding: .utf8)
    files.selectAudio(duplicates)
    files.start()
    let opened = Date().addingTimeInterval(10)
    while files.running && Date() < opened { wait(0.05) }
    files.query = "повтор"
    while files.matches == nil && Date() < opened { wait(0.05) }
    precondition(files.matches == [1, 2])
    files.editVisible(at: 1)
    files.update(\.original, value: "Second")
    precondition(files.editing == 2 && files.corrections[2]?.original == "Second")
    precondition(files.corrections[1] == nil)
    files.persistCorrections(to: temp)
    files.suspend()
    while files.saving && Date() < opened { wait(0.02) }
    files.resume()
    precondition(files.corrections.isEmpty && files.history.isEmpty && files.editing == nil)
    let unchanged = try String(contentsOf: duplicates, encoding: .utf8)
    precondition(unchanged == repeated)
    print("Repeated subtitle kept its original index after search")
    try checkLocator(files, temp: temp)
    try checkLargeTranscript(files, temp: temp)
    if let recovery = ProcessInfo.processInfo.environment["DICKTATOR_TEST_RECOVERY"] {
      files.selectAudio(URL(fileURLWithPath: recovery))
      files.start()
      let until = Date().addingTimeInterval(10)
      while files.running && Date() < until { wait(0.05) }
      precondition(files.reviewable && files.expanded && files.error.isEmpty)
      precondition(files.snapshot.restored?.recovery == true && !files.history.isEmpty)
      precondition(files.message.contains(tr("восстановлена", "recovered")))
      print("Interrupted recording opened · \(files.snapshot.durationMs) ms · \(files.history.count) phrases")
      files.suspend()
    }
    let subs = temp.appendingPathComponent("Титры.VTT")
    let example = "WEBVTT\n\n00:01.002 --> 00:03.004 align:start\nСегодня хорошая погода.\n"
    try example.write(to: subs, atomically: true, encoding: .utf8)
    files.selectAudio(subs)
    files.translate = false
    files.language = .russian
    precondition(files.isSubtitle && files.canProcessFile && files.actionTitle == tr("Открыть", "Open"))
    files.translate = true
    precondition(files.actionTitle == tr("Перевести", "Translate") && !files.probing)
    files.start()
    let end = Date().addingTimeInterval(30)
    while files.running && Date() < end { wait(0.05) }
    precondition(!files.running && !files.reviewable && files.history.count == 1, files.error)
    precondition(files.history[0].start == 1002 && files.history[0].end == 3004)
    precondition(files.history[0].translated.lowercased().contains("weather"))
    let source = try String(contentsOf: subs, encoding: .utf8)
    precondition(source == example)
    files.suspend()
    print("WebVTT import, offline translation and timing OK")
    files.snapshot.done = true
    files.snapshot.durationMs = 900
    files.snapshot.progress = 30
    precondition(!files.reviewable)
    files.clear()
    for key in ["DICKTATOR_TEST_MEDIA", "DICKTATOR_TEST_MP4"] {
      guard let media = ProcessInfo.processInfo.environment[key] else { continue }
      let url = URL(fileURLWithPath: media)
      files.selectAudio(url)
      files.selectAudio(manifest)
      wait(0.1)
      precondition(files.file == manifest && files.mediaTracks.isEmpty && !files.probing)
      files.selectAudio(url)
      let until = Date().addingTimeInterval(30)
      while files.probing && Date() < until { wait(0.02) }
      precondition(files.mediaTracks.count == 2 && !files.canProcessFile)
      for (index, expected) in [(1, "hello"), (0, "привет")] {
        let expectedLanguage: Language = index == 1 ? .english : .russian
        let stream = files.mediaTracks[index]
        precondition(stream.language == expectedLanguage.rawValue)
        let manual: Language = index == 1 ? .russian : .english
        files.language = manual
        files.chooseTrack(stream.id)
        precondition(files.canProcessFile && files.history.isEmpty && files.language == manual)
        let explicit = try files.parameters().0
        precondition(explicit.tracks.first?.language == manual.rawValue && explicit.fallbackLanguage == nil)
        files.language = .automatic
        let automatic = try files.parameters().0
        precondition(automatic.tracks.first?.language == "auto"
                     && automatic.fallbackLanguage == expectedLanguage.rawValue)
        files.language = expectedLanguage
        files.start()
        while files.running && Date() < until { wait(0.05) }
        precondition(files.reviewable && files.error.isEmpty, files.error)
        precondition(files.history.first?.original.lowercased().contains(expected) == true)
        files.seek(800)
        precondition(files.positionMs == 800)
      }
      files.suspend()
      precondition(files.mediaTracks.isEmpty && files.selectedTrack == nil)
      print("Multi-track file OK · \(url.pathExtension), two languages, separate transcriptions, no stale file")
    }
    let mic = StudioSource.microphone("")
    precondition((try? StudioSource.validate([mic, mic])) == nil)
    precondition((try? StudioSource.validate([.system, .system])) == nil)
    try StudioSource.validate([mic, .system])
    print("Studio jobs OK · translation, copy, swap, cancellation, suspend, selection")
  }

  static func checkUpdates(_ theme: String) throws {
    let status = WelcomeStatus()
    status.phase = .ready
    let model = UpdateController(status: status, current: "0.3")
    let update = GitHubUpdate(
      version: "0.4", asset: GitHubUpdate.releases, size: 38_812_160, sha256: "")
    let states: [(String, UpdateState)] = [
      ("checking", .checking), ("current", .current), ("available", .available(update)),
      ("downloading", .downloading(42)), ("verified", .ready(update, .downloadsDirectory)),
      ("failure", .failed(.integrity))
    ]
    for (name, state) in states {
      model.state = state
      try render(UpdateView(model: model, status: status), theme + "-update-" + name, 466, 298)
    }
  }

  static func checkStudio(_ theme: String) throws {
    let name = "DickTator.Studio." + UUID().uuidString
    let defaults = UserDefaults(suiteName: name)!
    defer { defaults.removePersistentDomain(forName: name) }
    let status = WelcomeStatus()
    status.mic = true
    status.ax = true
    status.phase = .ready
    let workspace = StudioWorkspace(settings: SettingsStore(defaults), status: status, preferences: defaults)
    precondition(StudioInterruption(NSWorkspace.screensDidSleepNotification) == .display)
    precondition(StudioInterruption(StudioInterruption.unlocked) == .lock)
    workspace.suspend(.display)
    workspace.suspend(.lock)
    workspace.suspend(.display)
    workspace.resume(.display)
    workspace.resume(.system)
    precondition(workspace.suspended)
    workspace.showDictation()
    precondition(!workspace.showingDictation)
    workspace.resume(.lock)
    precondition(!workspace.suspended && !workspace.showingDictation)
    status.phase = .ready
    precondition(!status.holdsInstallation)
    let check = workspace.jobs[.file]!
    precondition(check.language == .automatic && check.languageOptions == Language.allCases)
    precondition(workspace.jobs[.text]?.languageOptions == Language.explicit)
    check.saving = true
    check.stateChanged()
    precondition(status.holdsInstallation)
    check.saving = false
    check.stateChanged()
    precondition(!status.holdsInstallation)
    let view = StudioView(studio: workspace)
    let ideal = StudioView.ideal
    let small = StudioView.minimum
    try render(view, theme + "-studio", ideal.width, ideal.height)
    let job = workspace.jobs[.record]!
    precondition(job.lanes.allSatisfy { $0.language == .automatic })
    let app = OutputProcess(id: 99, pid: 1234, name: "Player")
    job.processes = [app]
    job.lanes[1].source = .application(app)
    job.tracks = [.init(name: tr("Микрофон", "Microphone"), language: "auto"),
                  .init(name: "Player", language: "auto")]
    job.levels = (0..<80).map { i in
      let x = Double(i)
      let amplitude: Double = sin(x * 0.31) * sin(x * 0.81)
      return Int(8.0 + abs(amplitude * 90))
    }
    job.snapshot.durationMs = 83100
    job.snapshot.meters = [.init(level: 57, active: true, language: "ru"),
                           .init(level: 83, active: true, language: "en")]
    job.snapshot.recent = [
      .init(track: 0, start: 72200, end: 75010, original: "Когда начнём запись?",
            translated: "When do we start recording?", language: "ru"),
      .init(track: 1, start: 77000, end: 79010, original: "Let's start after the break.",
            translated: "Давай начнём после перерыва.", language: "en"),
    ]
    job.snapshot.count = job.snapshot.recent.count
    job.running = true
    job.stateChanged()
    precondition(status.streamStatus?.contains(tr("Идёт запись", "Recording")) == true)
    try render(WelcomeView(status: status, settings: workspace.settings), theme + "-busy", WelcomeView.width)
    try render(view, theme + "-studio-record", ideal.width, ideal.height)
    try render(StudioCaptions(job: job), theme + "-captions", 770, 146)
    let meters = job.snapshot.meters
    for cue in job.snapshot.recent {
      job.snapshot.meters[cue.track].draft = cue.original
      job.snapshot.meters[cue.track].translated = cue.translated
    }
    precondition(StudioCaptions(job: job).presentation.columns.map(\.translated) == job.snapshot.recent.map(\.translated))
    try render(StudioCaptions(job: job), theme + "-captions-pair", 770, 146)
    job.snapshot.meters[0].draft = "Мы договорились обсудить последние изменения и записать вступление после перерыва."
    job.snapshot.meters[0].translated = "We agreed to discuss the latest changes and record the introduction after the break."
    job.snapshot.meters[1].draft = "Before we start the next recording, can you check that everyone can hear both speakers clearly?"
    job.snapshot.meters[1].translated = ""
    precondition(StudioCaptions(job: job).presentation.columns.map(\.translated) == [job.snapshot.meters[0].translated, ""])
    let third = OutputProcess(id: 100, pid: 4321, name: tr("Видеозвонок", "Video call"))
    job.lanes.append(.init(microphone: false, source: .application(third), language: .english))
    job.tracks.append(.init(name: third.title, language: "en"))
    job.snapshot.meters.append(.init(level: 45, active: true, draft: "I hear you.", translated: "Я вас слышу."))
    try render(StudioCaptions(job: job), theme + "-captions-trio", 770, 146)
    job.tracks.removeLast()
    job.lanes[2].source = .application(.init(id: third.id, pid: third.pid,
      name: "Long audio application name for testing layout"))
    job.snapshot.meters = meters + [.init(level: 45, active: true)]
    job.error = tr("Источник больше недоступен. Включи в нём звук и обнови список.",
                   "The source is unavailable. Play audio in the app and refresh the list.")
    try render(view, theme + "-studio-small", small.width, small.height)
    job.running = false
    job.stateChanged()
    precondition(status.streamStatus == nil)
    job.error = ""
    job.snapshot.done = true
    job.snapshot.folder = "/tmp/studio-test"
    job.history = job.snapshot.recent
    // Stand-in levels for the two independent inputs in this layout fixture.
    func sampleWaveform() -> [[UInt8]] {
      job.tracks.indices.map { track in
        let segments = job.history.filter { $0.track == track }
        return (0..<2048).map { i in
          let t = Double(i) / 2048 * Double(job.snapshot.durationMs)
          guard segments.contains(where: { t >= Double($0.start) && t < Double($0.end) })
            else { return 0 }
          let level = 0.55 + 0.22 * sin(t * 0.0031) + 0.22 * cos(t * 0.0013)
          let amplitude = level * abs(sin(t * 0.0053) * cos(t * 0.029))
          return UInt8(12 + amplitude * 231)
        }
      }
    }
    job.waveform = sampleWaveform()
    try render(view, theme + "-studio-review", small.width, small.height)
    job.seek(2310)
    job.isolate(1)
    precondition(job.positionMs == 2310 && !job.playing && job.solo == 1)
    job.expand()
    precondition(job.expanded)
    try render(view, theme + "-studio-search", small.width, small.height)
    let overlapping = StudioSnapshot.Cue(track: 0, start: 77_000, end: 78_500,
                                         original: "Да", translated: "Yes")
    job.seek(77_000)
    precondition(job.atPlayhead(job.history[1]) && !job.atPlayhead(overlapping))
    job.isolate(-1)
    precondition(job.atPlayhead(job.history[1]) && job.atPlayhead(overlapping))
    job.seek(78_500)
    precondition(job.atPlayhead(job.history[1]) && !job.atPlayhead(overlapping))
    job.history = [
      .init(track: 0, start: 2000, end: 7100, original: "Проверим оба микрофона.",
            translated: "Let's check both microphones.", language: "ru"),
      .init(track: 1, start: 11_200, end: 16_000, original: "I can hear you clearly.",
            translated: "Я тебя хорошо слышу.", language: "en"),
      .init(track: 0, start: 20_800, end: 26_100, original: "Let's record the introduction first.",
            translated: "Сначала запишем вступление.", language: "en"),
      .init(track: 1, start: 30_000, end: 35_400, original: "Я пришлю тебе сценарий.",
            translated: "I'll send you the script.", language: "ru"),
    ]
    // Both speakers switched languages on their original tracks.
    precondition(job.history.map(job.sourceLanguage(for:)) == [.russian, .english, .english, .russian])
    job.snapshot.count = job.history.count
    job.snapshot.durationMs = 37_000
    job.waveform = sampleWaveform()
    job.seek(23_760)
    precondition(job.history.filter(job.atPlayhead) == [job.history[2]])
    try render(view, theme + "-studio-timeline", ideal.width, ideal.height)
    job.snapshot.durationMs = 83100
    job.history = job.snapshot.recent
    job.waveform = sampleWaveform()
    job.snapshot.count = job.history.count
    job.edit(at: 1)
    job.update(\.translated, value: "Начнём после перерыва.")
    try render(view, theme + "-studio-editor", small.width, small.height)
    job.endEditing()
    job.clear()
    precondition(!job.expanded && job.query.isEmpty && job.matches == nil && job.waveform.isEmpty)
    precondition(!job.reviewable && job.positionMs == 0 && job.solo == -1)
    for page in [StudioPage.live, .file, .text, .dictation] {
      workspace.page = page
      if page == .file {
        check.selectAudio(URL(fileURLWithPath: "Interview.srt"))
        precondition(check.languageOptions == Language.explicit && check.language != .automatic)
        check.language = .english
        try render(view, theme + "-studio-subtitles", small.width, small.height)
        check.suspend()
        precondition(check.language == .automatic)
      }
      if page == .file, let media = ProcessInfo.processInfo.environment["DICKTATOR_TEST_MEDIA"] {
        let file = workspace.jobs[.file]!
        file.selectAudio(URL(fileURLWithPath: media))
        let deadline = Date().addingTimeInterval(5)
        while file.probing && Date() < deadline { wait(0.02) }
        precondition(file.mediaTracks.count == 2)
        file.language = .english
        file.chooseTrack(file.mediaTracks[0].id)
        precondition(file.language == .english)
        file.language = .automatic
        file.chooseTrack(file.mediaTracks[1].id)
        let selected = try file.parameters().0
        let fallback = file.mediaTracks[1].language ?? InterfaceLanguage.current.rawValue
        precondition(file.language == .automatic && selected.fallbackLanguage == fallback)
        try render(view, theme + "-studio-streams", small.width, small.height)
        file.suspend()
      }
      if page == .text {
        let text = workspace.jobs[.text]!
        text.input = "Сегодня хорошая погода."
        let cue = StudioSnapshot.Cue(track: 0, start: 0, end: 0, original: text.input,
                                     translated: "The weather is nice today.")
        text.history = [cue]
        text.snapshot.done = true
        text.snapshot.count = 1
        text.snapshot.recent = [cue]
      }
      try render(view, theme + "-studio-" + page.rawValue, small.width, small.height)
    }
    print(theme, "studio panels and captions OK")
  }

  static func comparison() throws {
    func snapshot(_ name: String, _ width: CGFloat) -> some View {
      let url = output.appendingPathComponent(name + ".png")
      let image = NSImage(contentsOf: url)!
      return Image(nsImage: image).resizable().aspectRatio(contentMode: .fit).frame(width: width)
    }
    let preview = HStack(spacing: 28) {
      ForEach(["light", "dark"], id: \.self) { theme in
        VStack(spacing: 24) {
          snapshot(theme + "-ready", WelcomeView.width)
            .clipShape(RoundedRectangle(cornerRadius: 19, style: .continuous))
            .shadow(color: .black.opacity(0.16), radius: 11, y: 6)
          snapshot(theme + "-listening", 420)
            .shadow(color: .black.opacity(0.15), radius: 9, y: 4)
        }
      }
    }
    .padding(32)
    .background(Color(red: 0.87, green: 0.86, blue: 0.92))
    try render(preview, "Preview", 2 * WelcomeView.width + 92)
  }

  /// Main-thread work through the actual SwiftUI panel. Excludes speech, GPU and compositor time.
  static func measureDrafts() {
    let overlay = OverlayController()
    overlay.begin("ru")
    overlay.listening()
    defer { overlay.hide(immediate: true) }
    wait(0.12)
    guard let panel = NSApp.windows.first(where: { $0 is NSPanel && $0.isVisible }),
      let host = panel.contentView
    else { fatalError("Missing overlay") }
    let phrase = "Перенесём встречу на завтра и обсудим новую версию приложения. "
    let long = String(repeating: phrase, count: 5)
    let cases = [
      ("short", "Добрый день! "), ("long", long),
      ("many-words", String(repeating: "а я и ты мы ", count: 25)), ("unchanged", long),
    ]
    for (name, prefix) in cases {
      var update = [Double]()
      var display = [Double]()
      for i in 0..<65 {
        let draft = prefix + (name == "unchanged" ? "Завтра" : "Вариант \(i)")
        autoreleasepool {
          let start = DispatchTime.now().uptimeNanoseconds
          overlay.draft(draft)
          let changed = DispatchTime.now().uptimeNanoseconds
          host.layoutSubtreeIfNeeded()
          panel.displayIfNeeded()
          let end = DispatchTime.now().uptimeNanoseconds
          if i >= 5 {
            update.append(Double(changed - start) / 1e6)
            display.append(Double(end - start) / 1e6)
          }
        }
        wait(0.001)
      }
      func summary(_ samples: [Double]) -> String {
        let values = samples.sorted()
        return [0.50, 0.95].map { q in
          String(format: "%.3f", values[Int(ceil(Double(values.count) * q)) - 1])
        }.joined(separator: "/")
      }
      print(
        name, "n=\(display.count) ms p50/p95 update=\(summary(update)) display=\(summary(display))")
    }
    precondition(!panel.isKeyWindow)
  }

  static func checkCaptionDrafts() {
    for (size, weight, lines) in [(19, NSFont.Weight.medium, 4), (19, .medium, 2), (21, .semibold, 2),
                                  (16, .medium, 4), (16, .medium, 2), (18, .semibold, 2)] {
      let font = NSFont.systemFont(ofSize: CGFloat(size), weight: weight)
      let limit = ceil(NSLayoutManager().defaultLineHeight(for: font)) * CGFloat(lines)
      for width: CGFloat in [197, 284, 307, 506, 636] {
        let tail = "Давай начнём. Let's begin. e\u{301}🌍"
        for text in [tail, String(repeating: "Пример длинной фразы. ", count: 35) + tail,
                     String(repeating: "W", count: 600) + "e\u{301}🌍"] {
          let suffix = DraftLayout.suffix(text, width: width, font: font, maxHeight: limit)
          precondition(DraftLayout.height(suffix, width: width, font: font) <= limit)
          precondition(suffix.hasSuffix("é🌍"))
          if DraftLayout.height(text, width: width, font: font) <= limit {
            precondition(suffix == text)
          } else {
            precondition(suffix.hasPrefix("…") && text.hasSuffix(suffix.dropFirst()))
          }
        }
      }
    }
    print("caption suffixes OK")
  }

  // A search field can take down/up events from a SwiftUI timeline.
  // Use a standalone synthetic job and dispatch only inside its own panel.
  static func checkScrubber() {
    let suite = "DickTator.Scrub." + UUID().uuidString
    let defaults = UserDefaults(suiteName: suite)!
    defer { defaults.removePersistentDomain(forName: suite) }
    let job = StudioJob(.record, preferences: defaults)
    job.snapshot.done = true
    job.snapshot.durationMs = 10_000
    job.snapshot.folder = output.path
    job.waveform = [Array(repeating: 0, count: 2048)]
    var target: Int?
    let binding = Binding<Int?>(get: { target }, set: { target = $0 })
    let content = VStack(spacing: 0) {
      TextField(tr("Поиск", "Search"), text: .constant("")).frame(height: 36)
      StudioTimeline(job: job, target: binding, expanded: true)
    }.frame(width: 580, height: 86)
    let panel = NSPanel(contentRect: NSRect(x: 0, y: 0, width: 580, height: 86),
                        styleMask: [.borderless, .nonactivatingPanel], backing: .buffered, defer: false)
    let host = NSHostingView(rootView: content)
    panel.isReleasedWhenClosed = false
    panel.ignoresMouseEvents = true
    panel.animationBehavior = .none
    panel.contentView = host
    panel.center()
    panel.orderBack(nil)
    defer { panel.close() }
    wait(0.15)
    func send(_ kind: NSEvent.EventType, _ x: CGFloat) {
      let point = host.convert(NSPoint(x: x, y: host.isFlipped ? 50 : 36), to: nil)
      let event = NSEvent.mouseEvent(with: kind, location: point, modifierFlags: [],
        timestamp: ProcessInfo.processInfo.systemUptime, windowNumber: panel.windowNumber,
        context: nil, eventNumber: 0, clickCount: 1, pressure: 1)!
      precondition(event.window === panel)
      NSApp.sendEvent(event)
      wait(0.03)
    }
    send(.leftMouseDown, 290)
    send(.leftMouseUp, 290)
    precondition(job.positionMs == 5000 && !job.playing && target == nil)
    send(.leftMouseDown, 174)
    send(.leftMouseDragged, 406)
    precondition(target == 7000 && job.positionMs == 5000)
    send(.leftMouseUp, 406)
    precondition(job.positionMs == 7000 && target == nil)
    let key = String(UnicodeScalar(NSRightArrowFunctionKey)!)
    let event = NSEvent.keyEvent(with: .keyDown, location: .zero, modifierFlags: [.function, .numericPad],
      timestamp: ProcessInfo.processInfo.systemUptime, windowNumber: panel.windowNumber, context: nil,
      characters: key, charactersIgnoringModifiers: key, isARepeat: false, keyCode: 124)!
    precondition(event.window === panel)
    panel.sendEvent(event)
    wait(0.04)
    precondition(job.positionMs == 8000 && !job.playing)
    print("studio timeline click, scrub and arrows OK")
  }

  // Drive only the field editors inside this process, without the clipboard or a keyboard tap.
  static func checkStudioFocus() {
    let suite = "DickTator.Focus." + UUID().uuidString
    let defaults = UserDefaults(suiteName: suite)!
    defer { defaults.removePersistentDomain(forName: suite) }
    let sample = String(repeating: "Строка диктовки. ", count: 55) + "Конец."
    let job = StudioJob(.record, preferences: defaults)
    job.mayPlay = { false }
    job.tracks = [.init(name: "Тест", language: "ru")]
    job.history = [.init(track: 0, start: 1000, end: 2000, original: sample, translated: "End.")]
    job.snapshot.done = true
    job.snapshot.count = 1
    let host = NSHostingController(rootView: StudioResult(job: job).environment(\.liveMaterials, false))
    host.sizingOptions = []
    let panel = NSPanel(contentViewController: host)
    panel.styleMask = [.borderless, .nonactivatingPanel]
    panel.setContentSize(NSSize(width: 604, height: 520))
    panel.isReleasedWhenClosed = false
    panel.ignoresMouseEvents = true
    panel.animationBehavior = .none
    panel.center()
    panel.orderBack(nil)
    defer { panel.close() }
    wait(0.13)

    job.expand()
    wait(0.15)
    guard let search = panel.firstResponder as? NSTextView else { fatalError("Missing search focus") }
    search.insertText(sample, replacementRange: search.selectedRange())
    wait(0.12)
    precondition(job.query == sample)
    job.query = ""
    job.edit(at: 0)
    wait(0.15)
    guard let text = panel.firstResponder as? NSTextView else { fatalError("Missing editor focus") }
    precondition(text.string == sample)
    if #available(macOS 15.0, *) { precondition(text.selectedRange().location == 0) }
    job.endEditing()
    wait(0.15)
    precondition((panel.firstResponder as? NSTextView)?.string == "")
    precondition(panel.makeFirstResponder(nil))
    wait(0.05)
    let find = NSEvent.keyEvent(with: .keyDown, location: .zero, modifierFlags: .command,
      timestamp: ProcessInfo.processInfo.systemUptime, windowNumber: panel.windowNumber,
      context: nil, characters: "f", charactersIgnoringModifiers: "f", isARepeat: false, keyCode: 3)!
    precondition(find.window === panel && panel.performKeyEquivalent(with: find))
    wait(0.12)
    precondition((panel.firstResponder as? NSTextView)?.string == "")
    print("studio search and editor focus OK")
  }

  static func checkDrafts() {
    let phrases = [
      "Добрый день! Давай проверим, как переносится текст на новую строку. ",
      "The updated release is ready. Let's check the latest build today. ",
      "A B C I a b c d e f g h i j k l m n o p ",
    ]
    for width: CGFloat in [260, 374] {
      for phrase in phrases {
        for count in [1, 2, 5, 9] {
          let text = String(repeating: phrase, count: count) + "Это конец."
          let suffix = DraftLayout.suffix(text, width: width)
          precondition(suffix.hasSuffix("Это конец."))
          precondition(DraftLayout.height(suffix, width: width) <= DraftLayout.maxHeight)
          if DraftLayout.height(text, width: width) <= DraftLayout.maxHeight {
            precondition(suffix == text)
          } else {
            // Independent linear scan from the end checks that the previous word did not fit.
            let words = text.split(separator: " ")
            var expected = ""
            for start in words.indices.dropFirst().reversed() {
              let candidate = "… " + text[words[start].startIndex...]
              if DraftLayout.height(candidate, width: width) > DraftLayout.maxHeight { break }
              expected = candidate
            }
            precondition(suffix == expected)
          }
        }
      }
      let word = String(repeating: "W", count: 600) + "e\u{301}🌍"
      let suffix = DraftLayout.suffix(word, width: width)
      precondition(
        suffix.hasSuffix("é🌍") && DraftLayout.height(suffix, width: width) <= DraftLayout.maxHeight)
    }
    print("draft suffixes OK")
  }

  // Exercise the actual close and minimize selectors inside this process.
  // No global shortcuts, display capture or audio devices are needed.
  static func checkMenuBarWindows() {
    let suite = "DickTator.MenuBar." + UUID().uuidString
    let defaults = UserDefaults(suiteName: suite)!
    defer { defaults.removePersistentDomain(forName: suite) }
    let status = WelcomeStatus()
    let workspace = StudioWorkspace(
      settings: SettingsStore(defaults), status: status, preferences: defaults)
    defer { workspace.suspend(.system) }

    func shown() -> NSWindow {
      let windows = NSApp.windows.filter { $0.delegate === workspace && $0.isVisible }
      precondition(windows.count == 1 && NSApp.activationPolicy() == .accessory)
      precondition(!windows[0].isMiniaturized)
      return windows[0]
    }

    func hidden(_ window: NSWindow) {
      precondition(!window.isVisible && !window.isMiniaturized && !workspace.showingDictation)
      precondition(!NSApp.windows.contains { $0.delegate === workspace && $0.isVisible })
    }

    workspace.showDictation()
    let compact = shown()
    precondition(workspace.showingDictation && !compact.styleMask.contains(.resizable))
    compact.performClose(nil)
    hidden(compact)
    workspace.reopen()
    precondition(shown() === compact)
    compact.performMiniaturize(nil)
    hidden(compact)

    workspace.show(.text)
    let studio = shown()
    precondition(studio !== compact && studio.styleMask.contains(.resizable))
    let draft = workspace.jobs[.text]!
    draft.input = "Сохрани эту строку."
    studio.performMiniaturize(nil)
    hidden(studio)
    workspace.reopen()
    precondition(shown() === compact)
    status.openStudio()
    precondition(shown() === studio && workspace.page == .text)
    precondition(workspace.jobs[.text]?.input == "Сохрани эту строку.")
    studio.performClose(nil)
    hidden(studio)
    print("Compact dictation and Studio close, minimize and reopen in the menu bar")
  }

  static func main() throws {
    let a = NSApplication.shared
    a.setActivationPolicy(.accessory)
    if CommandLine.arguments.contains("--measure") {
      measureDrafts()
      return
    }
    try FileManager.default.createDirectory(at: output, withIntermediateDirectories: true)
    precondition(PulseArt.menu.isTemplate && PulseArt.menu.size == NSSize(width: 18, height: 18))
    precondition(Set(PulseArt.menu.representations.map(\.pixelsWide)).isSuperset(of: [18, 36]))
    precondition(PulseArt.icon.representations.contains { $0.pixelsWide == 1024 })
    print("Interface language", InterfaceLanguage.current.rawValue)
    checkDrafts()
    if composited {
      checkScrubber()
      checkStudioFocus()
      checkMenuBarWindows()
    }
    checkCaptionDrafts()
    checkMenu()
    try checkJobs()
    let overlay = OverlayController(liveMaterials: composited)
    let owner = NSWorkspace.shared.frontmostApplication?.processIdentifier
    for (name, appearance) in [("light", NSAppearance.Name.aqua), ("dark", .darkAqua)] {
      a.appearance = NSAppearance(named: appearance)
      try checkStudio(name)
      try checkUpdates(name)
      try contrast(name == "light" ? .light : .dark, name)
      func now() -> Double { ProcessInfo.processInfo.systemUptime * 1000 }
      let t = now()
      overlay.begin(Language.automatic.shortName)
      guard let panel = a.windows.compactMap({ $0 as? NSPanel }).first(where: { $0.isVisible }),
        let host = panel.contentView
      else { fatalError("Missing overlay") }
      panel.displayIfNeeded()
      print("order/first display", now() - t, "ms")
      func check(_ state: String) throws {
        wait(0.14)
        precondition(!panel.isKeyWindow && !panel.canBecomeMain)
        precondition(panel.isVisible && host.bounds.width > 0 && host.bounds.height >= 48)
        try capture(host, name + "-" + state)
      }
      // Pixel alignment can add a point on odd-sized visible frames.
      precondition((212...213).contains(host.bounds.width) && (50...51).contains(host.bounds.height))
      try check("connecting")
      overlay.preparing()
      try check("loading")
      overlay.begin(Language.automatic.shortName)
      overlay.listening()
      try check("compact")
      overlay.processing()
      try check("compact-processing")
      overlay.begin(Language.automatic.shortName)
      overlay.draft("OK.", language: .english)
      overlay.listening()
      try check("detected-en")
      // An early language decision must preserve the text already on screen.
      overlay.draft(nil, language: .russian)
      try check("detected-ru")
      let draftFrame = panel.frame
      overlay.draft("", language: .russian)
      panel.displayIfNeeded()
      precondition(panel.frame == draftFrame)
      overlay.processing()
      precondition(panel.frame == draftFrame)
      overlay.draft("Да.", language: .russian)
      panel.displayIfNeeded()
      precondition(panel.frame == draftFrame && !panel.isKeyWindow)
      print(name, "HUD · frame stable through retraction, key-up and final draft", draftFrame.size)
      overlay.begin(Language.russian.shortName)
      overlay.listening()
      for n: Float in [0.63, 0.83, 0.97] { overlay.volume(n) }
      overlay.draft("Давай перенесём встречу на завтра и обсудим новую версию приложения.")
      try check("listening")
      overlay.draft(String(repeating: "Новая версия готова к проверке. ", count: 10) + "Это конец.")
      try check("long")
      overlay.processing()
      try check("processing")
      overlay.manual("Давай обсудим это завтра.", language: .russian, uncertain: false, copy: {}, dismiss: {})
      precondition(!panel.ignoresMouseEvents)
      try check("manual")
      overlay.begin(Language.automatic.shortName)
      overlay.listening()
      overlay.processing()
      overlay.manual("Hi.", language: .english, uncertain: false, copy: {}, dismiss: {})
      try check("manual-short")
      overlay.manual("Hi.", language: .english, uncertain: false, retry: true, copy: {}, dismiss: {})
      try check("manual-retry")
      panel.setContentSize(NSSize(width: 250, height: 114))
      try check("manual-retry-narrow")
      overlay.manual("Давай обсудим это завтра.", language: .russian, uncertain: true, copy: {}, dismiss: {})
      try check("verify")
      panel.setContentSize(NSSize(width: 250, height: 114))
      try check("verify-narrow")
      overlay.noSpeech()
      try check("silence")
      overlay.microphoneError()
      precondition(panel.ignoresMouseEvents)
      try check("error")
      overlay.hide(immediate: true)
      precondition(!panel.isVisible)
      print(
        name, "overlay hidden, focus unchanged",
        owner == NSWorkspace.shared.frontmostApplication?.processIdentifier)
      let status = WelcomeStatus()
      status.mic = false
      status.ax = false
      status.phase = .ready
      let suite = "DickTator.Preview." + UUID().uuidString
      let defaults = UserDefaults(suiteName: suite)!
      defer { defaults.removePersistentDomain(forName: suite) }
      let settings = SettingsStore(defaults)
      let width = WelcomeView.width
      let view = WelcomeView(status: status, settings: settings)
      precondition(status.display == .permissions && !status.canFinish)
      let setup = try render(view, name + "-setup", width)
      status.mic = true
      try render(view, name + "-partial", width)
      status.ax = true
      precondition(status.canFinish)
      let ready = try render(view, name + "-ready", width)
      precondition(setup.size.height > ready.size.height && setup.size.height <= 650)
      settings.language = .english
      settings.automaticInsertion = false
      settings.device = "synthetic-unavailable"
      settings.shortcut = .commandShift
      try render(view, name + "-manual-settings", width)
      status.inputs = [Microphone(
        uid: "long", name: tr("Внешний USB-микрофон с очень длинным названием для проверки",
                              "External USB microphone with a long device name for layout testing"), id: 0)]
      settings.device = "long"
      try render(view, name + "-long-device", width)
      status.inputs = []
      settings.language = .automatic
      settings.automaticInsertion = true
      settings.device = ""
      settings.shortcut = .rightOption
      try render(
        PulseMenuHeader(status: status).background(Color(nsColor: .windowBackgroundColor)),
        name + "-header", 270, 54)
      try render(
        Image(nsImage: PulseArt.menu).renderingMode(.template)
          .frame(width: 32, height: 24).background(Color(nsColor: .windowBackgroundColor)),
        name + "-template", 32, 24)
      status.phase = .listening
      try render(
        PulseMenuHeader(status: status, activity:
          tr("Файлы · Распознаю…", "Files · Transcribing…"))
          .background(Color(nsColor: .windowBackgroundColor)),
        name + "-header-busy", 270, 54)
      precondition(status.phase.busy && !status.canFinish)
      let held = try render(view, name + "-held", width)
      let focused = try render(
        view.environment(\.controlActiveState, .key),
        name + "-focused", width, focusInput: true)
      // The left edge of the editor should change even if the shortcut is already highlighted.
      let x = 26 * held.pixelsWide / Int(width)
      // Anchor to the input, independent of wrapping in the privacy footer.
      let y = 335 * held.pixelsWide / Int(width)
      precondition(held.colorAt(x: x, y: y) != focused.colorAt(x: x, y: y))
      status.phase = .modelError
      precondition(!status.canFinish)
      let failure = try render(view, name + "-model", width)
      precondition(failure.size.height >= ready.size.height + 30)
      status.phase = .loading
      try render(view, name + "-loading", width)
    }
    try comparison()
  }
}
