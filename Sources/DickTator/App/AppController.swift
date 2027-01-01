import AppKit
import Core

enum LaunchFiles {
  // Finder uses application(_:open:). A direct invocation can pass paths or
  // file URLs. Don't interpret process flags and their values as documents.
  static func parse(_ arguments: [String]) -> [URL] {
    let paths = arguments.first == "--" ? arguments.dropFirst() : arguments[...]
    if arguments.first != "--", paths.contains(where: { $0.hasPrefix("-") }) { return [] }
    var files: [URL] = []
    for path in paths {
      guard !path.isEmpty else { return [] }
      if path.contains("://") {
        guard let url = URL(string: path), url.isFileURL else { return [] }
        if let host = url.host, !host.isEmpty, host.lowercased() != "localhost" { return [] }
        files.append(url)
      } else {
        files.append(URL(filePath: path, directoryHint: .notDirectory))
      }
    }
    return files
  }
}

@MainActor final class AppController: NSObject, NSApplicationDelegate {
  private let settings = SettingsStore()
  private let status = WelcomeStatus()
  private lazy var studio = StudioWorkspace(settings: settings, status: status)
  private lazy var menu = MenuBarController(settings, status: status)
  private lazy var updates = UpdateController(status: status)
  private lazy var dictation = DictationController(settings)
  private lazy var keys = HotkeyManager(settings)
  private var inputs: MicrophoneMonitor?
  private var permissionCheck: Timer?
  private var monitoring = false
  private var startedModel = false
  private var suspended: Bool { studio.suspended }
  private var ready = false
  private var pendingFiles: [URL] = []

  func application(_ application: NSApplication, open urls: [URL]) {
    guard !suspended, !urls.isEmpty else { return }
    if ready { studio.openFiles(urls) }
    else { pendingFiles.append(contentsOf: urls) }
  }

  func applicationDidFinishLaunching(_ notification: Notification) {
    NSApp.setActivationPolicy(.accessory)
    dictation.update = { [weak self] phase in
      self?.status.phase = phase
      self?.menu.refreshStatus()
    }
    prepareDictation()
    watchInputs()
    configureEditing()
    menu.showSetup = { [weak self] in self?.studio.showDictation() }
    menu.showStudio = { [weak self] in self?.studio.showStudio() }
    menu.pauseStudio = { [weak self] in self?.studio.recording?.pause() }
    menu.stopStudio = { [weak self] in self?.studio.current?.stop() }
    menu.checkUpdates = { [weak self] in self?.updates.show() }
    studio.changed = { [weak self] in
      guard let self else { return }
      if self.studio.recording != nil { self.dictation.cancelDeferred() }
      let current = self.studio.current
      self.menu.activity = current?.activityLabel
      self.menu.activityPage = current?.page
      self.menu.canPause = current?.capturing == true
      self.menu.paused = current?.snapshot.paused == true
      self.menu.refreshStatus()
    }
    settings.shortcutChanged = { [weak self] in
      guard let self else { return }
      if self.monitoring { self.keys.install() }
    }
    status.finish = { [weak self] in
      guard PermissionManager.ready else { return }
      self?.settings.configured = true
      self?.studio.hide()
    }
    dictation.canResume = { [weak self] in
      guard let self else { return false }
      return self.monitoring && !self.suspended && self.studio.recording == nil
        && self.keys.shortcutHeld
    }
    dictation.willStart = { [weak self] in self?.studio.stopPlayback() }
    keys.onAction = { [weak self] action in
      guard let self, !self.suspended, self.studio.recording == nil else { return false }
      return self.dictation.handle(action)
    }
    applyPermissions()
    let reason = NSAppleEventManager.shared().currentAppleEvent?
      .paramDescriptor(forKeyword: AEKeyword(keyAEPropData))?.enumCodeValue
    ready = true
    if pendingFiles.isEmpty {
      pendingFiles = LaunchFiles.parse(Array(CommandLine.arguments.dropFirst()))
    }
    if !pendingFiles.isEmpty {
      studio.openFiles(pendingFiles)
      pendingFiles.removeAll()
    } else if reason != OSType(keyAELaunchedAsLogInItem) { studio.showDictation() }
    let workspace = NSWorkspace.shared.notificationCenter
    for event in [
      NSWorkspace.willSleepNotification, NSWorkspace.screensDidSleepNotification,
      NSWorkspace.sessionDidResignActiveNotification,
    ] {
      workspace.addObserver(self, selector: #selector(suspend), name: event, object: nil)
    }
    for event in [
      NSWorkspace.didWakeNotification, NSWorkspace.sessionDidBecomeActiveNotification,
      NSWorkspace.screensDidWakeNotification,
    ] {
      workspace.addObserver(self, selector: #selector(resume), name: event, object: nil)
    }
    workspace.addObserver(
      self, selector: #selector(focusChanged),
      name: NSWorkspace.didActivateApplicationNotification, object: nil)
    DistributedNotificationCenter.default().addObserver(
      self, selector: #selector(suspend),
      name: StudioInterruption.locked, object: nil)
    DistributedNotificationCenter.default().addObserver(
      self, selector: #selector(resume),
      name: StudioInterruption.unlocked, object: nil)
    studio.presentationChanged = { [weak self] in
      guard let self else { return }
      if self.studio.showingDictation { self.applyPermissions() }
      else { self.scheduleChecks() }
    }
    scheduleChecks()
  }

  // An accessory app doesn't get the standard Edit menu from a storyboard.
  private func configureEditing() {
    let main = NSMenu()
    let edit = NSMenu(title: tr("Правка", "Edit"))
    for (title, selector, key) in [
      (tr("Отменить", "Undo"), Selector(("undo:")), "z"),
      (tr("Вернуть", "Redo"), Selector(("redo:")), "Z"),
      (tr("Вырезать", "Cut"), #selector(NSText.cut(_:)), "x"),
      (tr("Копировать", "Copy"), #selector(NSText.copy(_:)), "c"),
      (tr("Вставить", "Paste"), #selector(NSText.paste(_:)), "v"),
      (tr("Выбрать всё", "Select All"), #selector(NSText.selectAll(_:)), "a"),
    ] {
      edit.addItem(withTitle: title, action: selector, keyEquivalent: key)
    }
    let application = NSMenu()
    application.addItem(withTitle: tr("Скрыть окно", "Hide Window"),
                        action: #selector(NSWindow.performClose(_:)), keyEquivalent: "w")
    application.addItem(withTitle: tr("Свернуть в строку меню", "Minimize to Menu Bar"),
                        action: #selector(NSWindow.performMiniaturize(_:)), keyEquivalent: "m")
    application.addItem(withTitle: tr("Завершить DickTator", "Quit DickTator"),
                        action: #selector(NSApp.terminate(_:)), keyEquivalent: "q")
    main.addItem(withTitle: "DickTator", action: nil, keyEquivalent: "").submenu = application
    main.addItem(withTitle: edit.title, action: nil, keyEquivalent: "").submenu = edit
    NSApp.mainMenu = main
  }

  private func prepareDictation() {
    guard !suspended else { return }
    // Studio imports and translation don't need dictation permissions or a
    // resident dictation model. Keep it hot while the shortcut is permitted.
    guard status.permissions else {
      if startedModel {
        startedModel = false
        dictation.unload()
      }
      if status.phase != .permissions { status.phase = .permissions }
      return
    }
    guard !startedModel else { return }
    startedModel = true
    if status.phase != .loading { status.phase = .loading }
    dictation.load { [weak self] _ in self?.checkPermissions() }
  }
  private func watchInputs() {
    guard inputs == nil, !suspended else { return }
    inputs = MicrophoneMonitor(defaultChanged: { [weak self] in
      guard let self, self.settings.device.isEmpty else { return }
      self.dictation.cancelDeferred()
    }) { [weak self] devices in
      guard let self else { return }
      if !self.status.inputs.isEmpty && self.status.inputs != devices {
        self.dictation.cancelDeferred()
      }
      self.studio.updateInputs(devices)
    }
  }
  private func scheduleChecks() {
    let configuring = !status.permissions && studio.showingDictation
    let interval: TimeInterval? = suspended ? nil : (configuring ? 1 : 5)
    guard permissionCheck?.timeInterval != interval else { return }
    permissionCheck?.invalidate()
    permissionCheck = nil
    guard let interval else { return }
    let timer = Timer(fire: Date(timeIntervalSinceNow: interval), interval: interval, repeats: true) {
      [weak self] _ in Task { @MainActor in self?.checkPermissions() }
    }
    timer.tolerance = 0.25
    RunLoop.main.add(timer, forMode: .common)
    permissionCheck = timer
  }
  private func checkPermissions() {
    status.refresh()
    applyPermissions()
  }
  private func applyPermissions() {
    prepareDictation()
    menu.refreshStatus()
    scheduleChecks()
    let shouldMonitor = !suspended && status.permissions && (dictation.loaded || dictation.loading)
    if shouldMonitor && dictation.loaded { dictation.prepareDisplay() }
    guard shouldMonitor != monitoring else { return }
    monitoring = shouldMonitor
    if monitoring {
      keys.install()
    } else {
      keys.uninstall()
      dictation.cancel()
    }
  }
  @objc private func focusChanged(_ note: Notification) {
    dictation.invalidateTarget()
    // A user can grant permissions from Settings while our window is hidden.
    if !suspended, !startedModel { checkPermissions() }
  }
  @objc private func suspend(_ note: Notification) {
    guard let reason = StudioInterruption(note.name) else { return }
    let wasSuspended = suspended
    studio.suspend(reason)
    guard !wasSuspended else { return }
    inputs = nil
    monitoring = false
    keys.uninstall()
    dictation.cancel()
  }
  @objc private func resume(_ note: Notification) {
    guard let reason = StudioInterruption(note.name) else { return }
    studio.resume(reason)
    guard !suspended else { return }
    watchInputs()
    checkPermissions()
  }
  func applicationShouldHandleReopen(_ sender: NSApplication, hasVisibleWindows flag: Bool) -> Bool {
    studio.reopen()
    return true
  }
  func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool { false }
  func applicationShouldTerminate(_ sender: NSApplication) -> NSApplication.TerminateReply {
    studio.quit()
  }
  func applicationWillTerminate(_ notification: Notification) {
    permissionCheck?.invalidate()
    inputs = nil
    keys.uninstall()
    dictation.shutdown()
  }
}
