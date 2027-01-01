import AppKit
import Core

protocol DictationAudio: AnyObject {
  func load(completion: @escaping (Bool) -> Void)
  func unload()
  func start(
    _ id: UUID, device: String, language: Language,
    event: @escaping (AudioCaptureService.Event) -> Void)
  func stop(_ id: UUID, cancel: Bool)
  func shutdown()
}

extension AudioCaptureService: DictationAudio {}

protocol DictationDisplay: AnyObject {
  func preparing()
  func begin(_ code: String)
  func listening()
  func volume(_ value: Float)
  func draft(_ text: String?, language: Language?)
  func processing()
  func manual(
    _ text: String, language: Language?, uncertain: Bool, retry: Bool,
    copy: @escaping () -> Void, dismiss: @escaping () -> Void)
  func noSpeech()
  func microphoneError()
  func modelError()
  func hide(immediate: Bool)
}

extension OverlayController: DictationDisplay {}

final class DictationController {
  private let settings: SettingsStore
  private var display: DictationDisplay?
  private var overlay: DictationDisplay {
    if let display { return display }
    let panel = OverlayController()
    display = panel
    return panel
  }
  private let audio: DictationAudio
  private let permissionsReady: () -> Bool
  private let captureTarget: () -> DictationTarget?
  private let now: () -> TimeInterval
  private let insertion = TextInsertionService()
  private var target: DictationTarget?
  private var continuesPhrase = false
  private var state = DictationState()
  private var timeout: Timer?
  private let driverTimeout: DispatchTimeInterval
  private var driverTimer: DispatchWorkItem?
  private var loadToken: UUID?
  private(set) var loaded = false
  var loading: Bool { !loaded && loadToken != nil }
  private struct PendingPress {
    let id = UUID()
    let deadline: TimeInterval
    let revision: UInt
  }
  private var pending: PendingPress?
  var canResume: () -> Bool = { false }
  var willStart: () -> Void = {}
  var update: (PulseStatus) -> Void = { _ in }
  init(
    _ settings: SettingsStore, audio: DictationAudio = AudioCaptureService(),
    overlay: DictationDisplay? = nil,
    permissionsReady: @escaping () -> Bool = { PermissionManager.ready },
    captureTarget: @escaping () -> DictationTarget? = FocusedTarget.dictationTarget,
    driverTimeout: DispatchTimeInterval = .seconds(5),
    now: @escaping () -> TimeInterval = { ProcessInfo.processInfo.systemUptime }
  ) {
    self.settings = settings
    self.audio = audio
    self.display = overlay
    self.permissionsReady = permissionsReady
    self.captureTarget = captureTarget
    self.driverTimeout = driverTimeout
    self.now = now
  }
  // Warm the panel when the model is ready, unless an early key already showed it.
  func prepareDisplay() { _ = overlay }
  func load(_ completion: @escaping (Bool) -> Void) {
    cancelDeferred()
    let token = UUID()
    loadToken = token
    audio.load { [weak self] success in
      guard let self, self.loadToken == token else { return }
      self.loadToken = nil
      self.loaded = success
      if success {
        if self.pending != nil { self.state.ready() }
        if !self.resumeDeferred() { self.reset() }
      } else {
        self.cancelDeferred()
        self.target = nil
        self.display?.hide(immediate: true)
        self.state.fail()
        self.update(.modelError)
      }
      completion(success)
    }
  }

  func unload() {
    guard loaded || loadToken != nil else { return }
    cancel()
    loadToken = nil
    loaded = false
    audio.unload()
  }

  // Only a new key-down can reserve a single follow-up. The original session
  // owns its result until its insertion is confirmed or it finishes silently.
  private func deferStart() -> Bool {
    let press = PendingPress(deadline: now() + 0.75, revision: settings.dictationRevision)
    guard pending == nil, canResume(), permissionsReady() else { return false }
    if loading {
      let token = loadToken
      guard settings.automaticInsertion, let focus = captureTarget(),
        loadToken == token, canResume(), now() < press.deadline
      else { return false }
      target = focus
      overlay.preparing()
    }
    pending = press
    DispatchQueue.main.asyncAfter(deadline: .now() + max(0, press.deadline - now())) { [weak self] in
      guard let self, self.pending?.id == press.id else { return }
      self.cancelDeferred()
    }
    return true
  }

  private func current(_ press: PendingPress) -> Bool {
    pending?.id == press.id && settings.dictationRevision == press.revision
      && now() < press.deadline && canResume() && permissionsReady()
  }

  private func resumeDeferred(after text: String? = nil) -> Bool {
    guard let press = pending else { return false }
    // An AX request can block. Recheck the physical key and the deadline
    // afterwards, before requesting any audio from the device.
    guard current(press), settings.automaticInsertion,
      let focus = target?.next(after: text), current(press)
    else {
      cancelDeferred()
      return false
    }
    pending = nil
    return begin(focus, after: text)
  }

  func cancelDeferred() {
    guard pending != nil else { return }
    pending = nil
    if loading {
      target = nil
      display?.hide(immediate: true)
    }
  }

  // The capture queue can be stuck inside AVAudioEngine. Bound only driver
  // work, leaving listening and the final recognition pass unrestricted.
  private func watchDriver(_ token: UUID, phase: DictationState.Phase) {
    cancelDriverTimer()
    let timer = DispatchWorkItem { [weak self] in
      guard let self, self.state.id == token, self.state.phase == phase else { return }
      self.receive(.failed, token)
    }
    driverTimer = timer
    DispatchQueue.main.asyncAfter(deadline: .now() + driverTimeout, execute: timer)
  }

  private func cancelDriverTimer() {
    driverTimer?.cancel()
    driverTimer = nil
  }

  private func begin(_ focus: DictationTarget? = nil, after inserted: String? = nil) -> Bool {
    guard loaded, !state.busy, permissionsReady(), let token = state.begin(at: now()) else {
      return false
    }
    willStart()
    timeout?.invalidate()
    target = focus
    // Keep one bit from the confirmed insert, never read the editor's text.
    continuesPhrase = inserted?.last.map {
      $0.isLetter || $0.isNumber || ".,!?:;…»”)".contains($0)
    } == true
    overlay.begin(settings.language.shortName)
    update(.connecting)
    watchDriver(token, phase: .starting)
    audio.start(token, device: settings.device, language: settings.language) {
      [weak self] event in self?.receive(event, token)
    }
    // Manual mode never inspects the foreground field or changes its content.
    if state.recording, settings.automaticInsertion, focus == nil { target = captureTarget() }
    return true
  }

  /// A refused start must not arm cancellation for another session.
  @discardableResult
  func handle(_ action: KeyGesture.Action) -> Bool {
    if pending != nil && (action == .finish || action == .cancel) {
      cancelDeferred()
      return true
    }
    switch action {
    case .start:
      if loading || state.phase == .processing || state.phase == .inserting { return deferStart() }
      return begin()
    case .finish:
      guard state.recording else { return false }
      let token = state.id
      state.release(at: now())
      if state.phase == .cancelled {
        audio.stop(token, cancel: true)
        reset()
        return true
      }
      watchDriver(token, phase: .processing)
      audio.stop(token, cancel: false)
      overlay.processing()
      update(.processing)
    case .cancel:
      guard state.recording else { return false }
      cancel()
    case .none: return false
    }
    return true
  }

  private func receive(_ event: AudioCaptureService.Event, _ token: UUID) {
    guard token == state.id else { return }
    switch event {
    case .started:
      // The key may already have been released while the device was starting.
      guard state.phase == .starting else { return }
      cancelDriverTimer()
      state.started(token)
      overlay.listening()
      update(.listening)
    case .stopped:
      if state.phase == .processing { cancelDriverTimer() }
    case .draft(let preview, let language):
      // Key-up seals the input. Its last accepted packet can still yield
      // the first words and language while the final pass is running.
      if state.recording || state.phase == .processing {
        overlay.draft(preview, language: language)
      }
    case .volume(let value): if state.recording { overlay.volume(value) }
    case .failed, .modelError:
      guard state.recording || state.phase == .processing else { return }
      cancelDriverTimer()
      audio.stop(token, cancel: true)
      cancelDeferred()
      target = nil
      state.fail()
      if case .modelError = event {
        update(.modelError)
        overlay.modelError()
      } else {
        update(.microphoneError)
        overlay.microphoneError()
      }
      expire(in: 3)
    case .final(let value, let language):
      let text = InsertionPolicy.safeText(value)
      guard state.phase == .processing else { return }
      cancelDriverTimer()
      guard permissionsReady() else {
        cancel()
        return
      }
      guard state.claim(token, hasText: !text.isEmpty) else {
        if resumeDeferred() { return }
        target = nil
        update(.noSpeech)
        overlay.noSpeech()
        expire(in: 3)
        return
      }
      let separate = continuesPhrase && text.first.map {
        $0.isLetter || $0.isNumber || "«“(".contains($0)
      } == true
      // Only automatic insertion and its UTF-16 caret check include the
      // separator. Manual copy always retains the original spoken phrase.
      let payload = separate ? " " + text : text
      let complete: (TextInsertionService.Result) -> Void = { [weak self] result in
        guard let self, self.state.id == token, self.state.phase == .inserting else { return }
        self.state.complete(token, manual: result != .inserted)
        if result == .inserted {
          if !self.resumeDeferred(after: payload) { self.reset() }
          return
        }
        let retry = result == .manual && self.pending.map(self.current) == true
        self.cancelDeferred()
        self.target = nil
        self.update(result == .verify ? .verify : .manual)
        self.overlay.manual(
          text, language: language, uncertain: result == .verify, retry: retry,
          copy: { [weak self] in
            guard let self, self.state.id == token, self.state.phase == .manual else { return }
            if TextInsertionService.copy(text) { self.reset() }
          },
          dismiss: { [weak self] in
            guard let self, self.state.id == token, self.state.phase == .manual else { return }
            self.reset()
          })
        self.expire(in: 30)
      }
      if settings.automaticInsertion, let target {
        target.insert(payload, using: insertion, completion: complete)
      } else {
        complete(.manual)
      }
    }
  }
  private func expire(in seconds: TimeInterval) {
    timeout?.invalidate()
    let token = state.id
    timeout = Timer.scheduledTimer(withTimeInterval: seconds, repeats: false) { [weak self] _ in
      guard let self, self.state.id == token else { return }
      self.reset()
    }
  }
  func invalidateTarget() {
    cancelDeferred()
    target?.invalidate()
  }
  func cancel() {
    cancelDeferred()
    guard loaded else { return }
    audio.stop(state.id, cancel: true)
    insertion.restore()
    state.cancel()
    reset(immediate: true)
  }
  private func reset(immediate: Bool = false) {
    timeout?.invalidate()
    cancelDriverTimer()
    cancelDeferred()
    target = nil
    state.ready()
    display?.hide(immediate: immediate)
    update(.ready)
  }
  func shutdown() {
    cancel()
    loadToken = nil
    loaded = false
    audio.shutdown()
  }
}
