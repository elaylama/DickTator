import AppKit
import Core
import SwiftUI

final class StudioWindow: NSWindow {
  var cancelPreparation: (() -> Bool)?
  // Holding Start must not activate the Stop button that takes its place.
  // SwiftUI forwards repeated key equivalents even for non-repeating buttons.
  override func performKeyEquivalent(with event: NSEvent) -> Bool {
    if event.type == .keyDown, event.isARepeat,
       event.modifierFlags.intersection([.command, .control, .option, .shift]) == .command,
       event.charactersIgnoringModifiers == "\r" { return true }
    return super.performKeyEquivalent(with: event)
  }
  override func miniaturize(_ sender: Any?) { performClose(sender) }
  override func cancelOperation(_ sender: Any?) {
    if isVisible, isKeyWindow, cancelPreparation?() == true { return }
    super.cancelOperation(sender)
  }
}

// Display wake can precede login. Keep capture and private content disabled
// until every independently reported reason for suspending has cleared.
enum StudioInterruption: Hashable {
  case system, display, session, lock
  static let locked = Notification.Name("com.apple.screenIsLocked")
  static let unlocked = Notification.Name("com.apple.screenIsUnlocked")
  init?(_ name: Notification.Name) {
    switch name {
    case NSWorkspace.willSleepNotification, NSWorkspace.didWakeNotification: self = .system
    case NSWorkspace.screensDidSleepNotification, NSWorkspace.screensDidWakeNotification: self = .display
    case NSWorkspace.sessionDidResignActiveNotification, NSWorkspace.sessionDidBecomeActiveNotification: self = .session
    case Self.locked, Self.unlocked: self = .lock
    default: return nil
    }
  }
}

@MainActor final class StudioWorkspace: NSObject, ObservableObject, NSWindowDelegate {
  @Published var page: StudioPage = .record
  let settings: SettingsStore
  let status: WelcomeStatus
  private let preferences: UserDefaults
  private var activeJobs: [StudioPage: StudioJob] = [:]
  var jobs: [StudioPage: StudioJob] {
    if activeJobs.isEmpty { prepareStudio() }
    return activeJobs
  }
  var changed: () -> Void = {}
  var presentationChanged: () -> Void = {}
  private var window: NSWindow?
  private var compact: NSWindow?
  private var compactTopLeft: NSPoint?
  private var compactOpening = false
  private var captions: NSPanel?
  private var releaseWindows: DispatchWorkItem?
  private var terminating = false
  private var interruptions = Set<StudioInterruption>()
  var suspended: Bool { !interruptions.isEmpty }
  private var quitting = false

  var showingDictation: Bool {
    compact?.isVisible == true || (window?.isVisible == true && page == .dictation)
  }
  var recording: StudioJob? {
    if let job = activeJobs[.record], job.running { return job }
    if let job = activeJobs[.live], job.running { return job }
    return nil
  }
  var current: StudioJob? {
    recording ?? activeJobs[.file].flatMap { $0.running ? $0 : nil }
      ?? activeJobs[.text].flatMap { $0.running ? $0 : nil }
  }
  var working: Bool { activeJobs.values.contains { $0.running || $0.saving } }

  init(settings: SettingsStore, status: WelcomeStatus, preferences: UserDefaults = .standard) {
    self.settings = settings
    self.status = status
    self.preferences = preferences
    super.init()
    status.openStudio = { [weak self] in self?.showStudio() }
  }

  // The compact window, login item and global shortcut don't need to read
  // Studio preferences or create any of its observable jobs.
  private func prepareStudio() {
    activeJobs = Dictionary(uniqueKeysWithValues: StudioPage.allCases.filter { $0 != .dictation }
      .map { ($0, StudioJob($0, preferences: preferences)) })
    for job in activeJobs.values {
      if job.page.streams { job.updateInputs(status.inputs) }
      job.stateChanged = { [weak self] in self?.sync() }
      job.mayPlay = { [weak self] in
        guard let self else { return false }
        return !self.terminating && !self.suspended && !self.status.phase.busy && self.recording == nil
      }
      job.canStart = { [weak self, page = job.page] in
        guard let self, !self.terminating, !self.suspended else { return false }
        return !page.streams || (!self.status.phase.busy && self.recording == nil)
      }
    }
  }

  func updateInputs(_ devices: [Microphone]) {
    guard !suspended else { return }
    if status.inputs != devices { status.inputs = devices }
    for job in activeJobs.values where job.page.streams {
      job.updateInputs(devices)
    }
  }

  func select(_ page: StudioPage) {
    if self.page != page {
      stopPlayback()
      self.page = page
    }
    if page == .dictation {
      status.refresh()
    } else { jobs[page]?.refresh() }
    if window?.isVisible == true { updatePresentation() }
  }

  func openFiles(_ urls: [URL]) {
    guard !suspended, !terminating, let job = jobs[.file] else { return }
    show(.file)
    guard !job.running, !job.saving, job.editing == nil else {
      job.error = tr("Заверши работу с текущим файлом и повтори открытие.",
                     "Finish working on the current file, then try opening this one again.")
      return
    }
    guard urls.count == 1, let url = urls.first else {
      job.error = tr("Открой один файл за раз.", "Open one file at a time.")
      return
    }
    job.selectAudio(url)
    if job.file == url && job.isProject { job.start() }
  }

  func showDictation() {
    guard !suspended, !terminating else { return }
    if window?.isVisible == true { hide() }
    status.refresh()
    if compact == nil {
      let host = NSHostingController(rootView: WelcomeView(status: status, settings: settings))
      host.sizingOptions = [.preferredContentSize, .intrinsicContentSize]
      let w = StudioWindow(contentViewController: host)
      w.styleMask = [.titled, .closable, .miniaturizable]
      w.title = "DickTator"
      w.titleVisibility = .hidden
      w.titlebarAppearsTransparent = true
      w.backgroundColor = PulsePalette.window
      w.isReleasedWhenClosed = false
      w.isRestorable = false
      w.delegate = self
      if let point = compactTopLeft,
         let screen = NSScreen.screens.first(where: { $0.frame.contains(point) }) {
        w.setFrameTopLeftPoint(point)
        w.setFrame(w.constrainFrameRect(w.frame, to: screen), display: false)
      } else { w.center() }
      compact = w
    }
    NSApp.activate(ignoringOtherApps: true)
    let presenting = compact?.isVisible != true
    compact?.makeKeyAndOrderFront(nil)
    if presenting {
      compactOpening = true
      DispatchQueue.main.async { [weak self] in self?.compactOpening = false }
    }
    updatePresentation()
  }

  func reopen() {
    if window?.isVisible == true { show() }
    else { showDictation() }
  }

  func showStudio() {
    show(current?.page ?? (page == .dictation ? .record : page))
  }

  func show(_ requested: StudioPage? = nil) {
    guard !suspended, !terminating else { return }
    if compact?.isVisible == true { hide() }
    select(requested ?? page)
    if window == nil {
      let host = NSHostingController(rootView: StudioView(studio: self))
      host.sizingOptions = []
      let w = StudioWindow(contentViewController: host)
      w.cancelPreparation = { [weak self] in
        guard let self, !self.suspended, self.page.streams else { return false }
        return self.activeJobs[self.page]?.cancelVisiblePreparation() == true
      }
      w.styleMask = [.titled, .closable, .miniaturizable, .resizable]
      w.title = "DickTator"
      w.titleVisibility = .hidden
      w.titlebarAppearsTransparent = true
      w.backgroundColor = PulsePalette.window
      w.isReleasedWhenClosed = false
      w.isRestorable = false
      w.delegate = self
      let available = NSScreen.main?.visibleFrame.size ?? StudioView.ideal
      w.contentMinSize = StudioView.minimum
      w.setContentSize(.init(width: min(StudioView.ideal.width, available.width),
                             height: min(StudioView.ideal.height, available.height - 32)))
      w.center()
      w.setFrameAutosaveName("DickTator Studio")
      window = w
    }
    NSApp.activate(ignoringOtherApps: true)
    window?.makeKeyAndOrderFront(nil)
    updatePresentation()
  }

  func hide() {
    stopPlayback()
    if let compact, compact.isVisible {
      // Reversing an uncommitted presentation can make AppKit wait on the
      // window server. Keep ordinary minimize and close animations intact.
      let restore = compactOpening ? compact.animationBehavior : nil
      if restore != nil { compact.animationBehavior = .none }
      compact.orderOut(nil)
      if let restore { compact.animationBehavior = restore }
    }
    if window?.isVisible == true { window?.orderOut(nil) }
    status.testID = UUID()
    updatePresentation()
    releaseWindows?.cancel()
    if suspended {
      discardHiddenWindows()
    } else {
      // Keep a fast path for a quick toggle. Jobs, edits and the active
      // recording outlive both the AppKit windows and SwiftUI view trees.
      let release = DispatchWorkItem { [weak self] in self?.discardHiddenWindows() }
      releaseWindows = release
      DispatchQueue.main.asyncAfter(deadline: .now() + 8, execute: release)
    }
  }
  private func updatePresentation() {
    let visible = window?.isVisible == true
    for job in activeJobs.values {
      job.setPresented(visible && page == job.page)
    }
    presentationChanged()
  }
  private func discardHiddenWindows() {
    releaseWindows = nil
    if let compact, !compact.isVisible {
      compactTopLeft = NSPoint(x: compact.frame.minX, y: compact.frame.maxY)
      compact.delegate = nil
      compact.close()
      self.compact = nil
    }
    if let window, !window.isVisible {
      window.delegate = nil
      window.close()
      self.window = nil
    }
  }
  func stopPlayback() { for job in activeJobs.values { job.pausePlayback() } }
  func windowShouldClose(_ sender: NSWindow) -> Bool {
    hide()
    return false
  }
  private func sync() {
    let hold = working || activeJobs.values.contains { $0.editing != nil || $0.hasSuspendedEdits }
    if status.studioWorking != hold { status.studioWorking = hold }
    let label = recording?.activityLabel
    if status.streamStatus != label { status.streamStatus = label }
    objectWillChange.send()
    changed()
    if let job = recording, job.floating && job.capturing && !suspended {
      if captions == nil {
        let panel = NSPanel(
          contentRect: .zero, styleMask: [.borderless, .nonactivatingPanel],
          backing: .buffered, defer: false)
        panel.isFloatingPanel = true
        panel.becomesKeyOnlyIfNeeded = true
        panel.isMovableByWindowBackground = true
        panel.level = .floating
        panel.isOpaque = false
        panel.hasShadow = true
        panel.backgroundColor = .clear
        panel.hidesOnDeactivate = false
        panel.collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary, .ignoresCycle, .transient]
        panel.animationBehavior = .none
        panel.isReleasedWhenClosed = false
        let view = NSHostingView(rootView: StudioCaptions(job: job))
        view.sizingOptions = []
        panel.contentView = view
        let screen = NSScreen.main?.visibleFrame ?? NSRect(x: 0, y: 0, width: 1024, height: 768)
        let width = min(770, screen.width - 48)
        panel.setFrame(.init(x: screen.midX - width / 2, y: screen.minY + 44, width: width,
                             height: 146), display: true)
        panel.orderFrontRegardless()
        captions = panel
      }
    } else {
      captions?.orderOut(nil)
      captions = nil
    }
    if terminating && !working && !quitting {
      // A failed save leaves its editor open. Keep that draft available
      // even when Quit was requested while the writer was running.
      if let failed = activeJobs.values.first(where: { !$0.corrections.isEmpty || $0.hasSuspendedEdits }) {
        terminating = false
        DispatchQueue.main.async { [weak self] in
          NSApp.reply(toApplicationShouldTerminate: false)
          self?.show(failed.page)
        }
        return
      }
      quitting = true
      DispatchQueue.main.async { NSApp.reply(toApplicationShouldTerminate: true) }
    }
  }

  func suspend(_ reason: StudioInterruption) {
    guard interruptions.insert(reason).inserted, interruptions.count == 1 else { return }
    hide()
    for job in activeJobs.values { job.suspend() }
    sync()
  }
  func resume(_ reason: StudioInterruption) {
    guard interruptions.remove(reason) != nil, !suspended else { return }
    for job in activeJobs.values { job.resume() }
    sync()
  }
  func quit() -> NSApplication.TerminateReply {
    stopPlayback()
    if activeJobs.values.contains(where: { $0.hasSuspendedEdits && !$0.saving }) { return .terminateCancel }
    let edits = activeJobs.values.filter { !$0.saving && !$0.corrections.isEmpty }
    if let job = edits.first {
      show(job.page)
      let alert = NSAlert()
      alert.messageText = tr("Выйти без сохранения правок?", "Quit without saving changes?")
      alert.informativeText = tr("Несохранённые изменения расшифровок будут потеряны.",
                                 "You’ll lose any unsaved changes to your transcripts.")
      alert.addButton(withTitle: tr("Продолжить правку", "Keep Editing"))
      alert.addButton(withTitle: tr("Выйти без сохранения", "Quit Without Saving"))
      guard alert.runModal() == .alertSecondButtonReturn else { return .terminateCancel }
    }
    activeJobs.values.filter { !$0.saving }.forEach { $0.endEditing() }
    guard working else { return .terminateNow }
    terminating = true
    for job in activeJobs.values { job.stop() }
    sync()
    return .terminateLater
  }
}
