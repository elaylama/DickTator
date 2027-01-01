import Core
import Foundation
import XCTest

@testable import DickTator

private final class Field: DictationTarget {
  var available = true
  var deferConfirmation = false
  var duringCheck: () -> Void = {}
  var inserted = [String]()
  var resumedAfter = [String?]()
  var confirm: ((TextInsertionService.Result) -> Void)?

  func invalidate() { available = false }
  func next(after inserted: String?) -> DictationTarget? {
    resumedAfter.append(inserted)
    duringCheck()
    return available ? self : nil
  }
  func insert(
    _ text: String, using service: TextInsertionService,
    completion: @escaping (TextInsertionService.Result) -> Void
  ) {
    guard available else { return completion(.manual) }
    inserted.append(text)
    if deferConfirmation { confirm = completion } else { completion(.inserted) }
  }
}

/// No microphone, focus probes, keyboard events or system pasteboard. Deliver callbacks explicitly.
private final class Fixture: DictationAudio, DictationDisplay {
  typealias Event = AudioCaptureService.Event
  var seconds = 100.0
  var modelAvailable = true
  var deferredLoads = [(Bool) -> Void]()
  var deferLoad = false
  var unloads = 0
  var allowed = true
  var sessions = [(UUID, (Event) -> Void)]()
  var speechLanguages: [Language] = []
  var displayedLanguages: [String] = []
  var draftLanguages: [Language?] = []
  var draftText: [String?] = []
  var listeningCount = 0
  var displayedErrors: [PulseStatus] = []
  var stops = [(UUID, Bool)]()
  var status = [PulseStatus]()
  var manualText = [String]()
  var manualLanguages = [Language?]()
  var retryHints = [Bool]()
  var lastDismiss: (() -> Void)?
  var visible = false
  var focusChecks = 0
  var field: Field?
  var held = true
  var studioBusy = false
  private let suite = "DickTator.test." + UUID().uuidString
  var settings: SettingsStore
  init() { settings = SettingsStore(UserDefaults(suiteName: suite)!) }
  deinit { UserDefaults(suiteName: suite)?.removePersistentDomain(forName: suite) }

  func makeController(driverTimeout: DispatchTimeInterval = .seconds(5)) -> DictationController {
    let c = DictationController(
      settings, audio: self, overlay: self,
      permissionsReady: { self.allowed }, captureTarget: { self.focusChecks += 1; return self.field },
      driverTimeout: driverTimeout, now: { self.seconds })
    c.canResume = { self.held && !self.studioBusy }
    c.update = { [weak self] in self?.status.append($0) }
    c.load { XCTAssertEqual($0, self.modelAvailable) }
    return c
  }
  func load(completion: @escaping (Bool) -> Void) {
    if deferLoad { deferredLoads.append(completion) }
    else { completion(modelAvailable) }
  }
  func unload() { unloads += 1 }
  func start(_ id: UUID, device: String, language: Language, event: @escaping (Event) -> Void) {
    speechLanguages.append(language)
    sessions.append((id, event))
  }
  func stop(_ id: UUID, cancel: Bool) { stops.append((id, cancel)) }
  func shutdown() {}
  func preparing() { visible = true }
  func begin(_ code: String) {
    displayedLanguages.append(code)
    visible = true
  }
  func listening() { listeningCount += 1 }
  func processing() {}
  func volume(_ value: Float) {}
  func draft(_ text: String?, language: Language?) {
    draftText.append(text)
    draftLanguages.append(language)
  }
  func manual(
    _ text: String, language: Language?, uncertain: Bool, retry: Bool,
    copy: @escaping () -> Void, dismiss: @escaping () -> Void
  ) {
    manualText.append(text)
    manualLanguages.append(language)
    retryHints.append(retry)
    lastDismiss = dismiss
  }
  func microphoneError() { displayedErrors.append(.microphoneError) }
  func modelError() { displayedErrors.append(.modelError) }
  func noSpeech() {}
  func hide(immediate: Bool) { visible = false }
  func release(_ controller: DictationController, after duration: TimeInterval = 1.0) {
    controller.handle(.start)
    seconds += duration
    controller.handle(.finish)
  }
}

final class DictationTests: XCTestCase {
  func testOnlyConfirmedStartShowsListeningAndDoesNotRestartAnEarlyDraft() throws {
    let f = Fixture()
    let c = f.makeController()
    defer { c.shutdown() }
    XCTAssertTrue(c.handle(.start))
    let send = try XCTUnwrap(f.sessions.first?.1)
    XCTAssertEqual(f.status.last, .connecting)
    XCTAssertTrue(PulseStatus.connecting.busy)
    send(.draft("Hello", language: .english))
    XCTAssertEqual(f.status.last, .connecting)
    XCTAssertEqual(f.draftLanguages, [.english])
    send(.started)
    send(.started)
    XCTAssertEqual(f.listeningCount, 1)
    XCTAssertEqual(f.displayedLanguages.count, 1)
    XCTAssertEqual(f.status.last, .listening)
    f.seconds += 0.5
    XCTAssertTrue(c.handle(.finish))
    send(.started)
    XCTAssertEqual(f.status.last, .processing)
    XCTAssertEqual(f.listeningCount, 1)
    send(.final("Привет", language: .russian))
    XCTAssertEqual(f.manualLanguages, [.russian])
  }

  func testShortDictationCanGetItsLanguageOnlyAtFinish() throws {
    let name = "DickTator.test." + UUID().uuidString
    let prefs = try XCTUnwrap(UserDefaults(suiteName: name))
    defer { prefs.removePersistentDomain(forName: name) }
    let f = Fixture()
    f.settings = SettingsStore(prefs)
    f.settings.automaticInsertion = false
    let c = f.makeController()
    defer { c.shutdown() }
    for (text, language) in [("Да", Language.russian), ("Hi", .english)] {
      XCTAssertTrue(c.handle(.start))
      let send = try XCTUnwrap(f.sessions.last?.1)
      send(.started)
      f.seconds += 0.32
      XCTAssertTrue(c.handle(.finish))
      send(.final(text, language: language))
      XCTAssertEqual(f.status.last, .manual)
      XCTAssertEqual(f.manualText.last, text)
    }
    XCTAssertTrue(f.draftLanguages.isEmpty)
    XCTAssertEqual(f.manualLanguages, [.russian, .english])
    XCTAssertEqual(f.settings.language, .automatic)
  }

  func testLastAcceptedDraftCanArriveAfterReleaseWithoutRestartingListening() throws {
    let f = Fixture()
    f.settings.automaticInsertion = false
    let c = f.makeController()
    defer { c.shutdown() }
    f.release(c)
    let send = try XCTUnwrap(f.sessions.first?.1)
    send(.draft(nil, language: .english))
    send(.stopped)
    send(.draft("Hi", language: .english))
    send(.draft("", language: .russian))
    send(.draft("Да", language: .russian))
    send(.started)
    XCTAssertEqual(f.status.last, .processing)
    XCTAssertEqual(f.listeningCount, 0)
    XCTAssertEqual(f.draftText, [nil, "Hi", "", "Да"])
    XCTAssertEqual(f.draftLanguages, [.english, .english, .russian, .russian])
    XCTAssertTrue(f.manualText.isEmpty)
    send(.final("Да.", language: .russian))
    send(.draft("Late", language: .english))
    XCTAssertEqual(f.status.last, .manual)
    XCTAssertEqual(f.manualText, ["Да."])
    XCTAssertEqual(f.manualLanguages, [.russian])
    XCTAssertTrue(c.handle(.start))
    send(.draft(nil, language: .english))
    XCTAssertEqual(f.draftText.count, 4)
  }

  func testCancelDuringFinalRecognitionSuppressesFurtherDraftsAndResults() throws {
    let f = Fixture()
    let c = f.makeController()
    defer { c.shutdown() }
    f.release(c)
    let send = try XCTUnwrap(f.sessions.first?.1)
    send(.stopped)
    c.cancel() // Session lock or loss of permissions.
    send(.draft("Late", language: .english))
    send(.final("Late", language: .english))
    XCTAssertFalse(f.visible)
    XCTAssertTrue(f.draftText.isEmpty && f.manualText.isEmpty)
    XCTAssertEqual(f.status.last, .ready)
  }

  func testReleaseOrEscapeDuringConnectionCannotShowLateListening() throws {
    let f = Fixture()
    let c = f.makeController()
    defer { c.shutdown() }
    for action in [KeyGesture.Action.finish, .cancel] {
      XCTAssertTrue(c.handle(.start))
      let send = try XCTUnwrap(f.sessions.last?.1)
      f.seconds += action == .finish ? 0.06 : 0.75
      XCTAssertTrue(c.handle(action))
      send(.started)
      send(.draft("Late", language: .english))
      send(.failed)
      send(.final("Late", language: .english))
      XCTAssertEqual(f.status.last, .ready)
      XCTAssertFalse(f.visible)
    }
    XCTAssertEqual(f.stops.map(\.1), [true, true])
    XCTAssertEqual(f.listeningCount, 0)
    XCTAssertTrue(f.draftLanguages.isEmpty)
    XCTAssertTrue(f.manualText.isEmpty)
  }

  func testKeyUpRetiresAQueuedStartBeforeDeviceDiscovery() {
    let blocked = DispatchQueue(label: "DickTator.test.input")
    let audio = AudioCaptureService(captureTarget: blocked)
    defer { audio.shutdown() }
    for cancel in [true, false] {
      let id = UUID()
      var events = [AudioCaptureService.Event]()
      blocked.suspend()
      audio.start(id, device: "test-unavailable-\(id)", language: .automatic) { events.append($0) }
      audio.stop(id, cancel: cancel)
      blocked.resume()
      let deadline = Date().addingTimeInterval(2)
      while events.isEmpty && Date() < deadline {
        RunLoop.main.run(until: Date().addingTimeInterval(0.005))
      }
      XCTAssertEqual(events.count, 1)
      guard case .final("", nil) = events.first else {
        XCTFail("A retired input request must not open the device or report a device error")
        return
      }
    }
  }

  func testOnlyCurrentAudioRequestCanReportADeviceFailure() {
    let blocked = DispatchQueue(label: "DickTator.test.late-driver")
    let audio = AudioCaptureService(captureTarget: blocked)
    blocked.suspend()
    defer {
      audio.shutdown()
      blocked.resume()
    }
    let old = UUID(), current = UUID()
    var reports = [AudioCaptureService.Event]()
    let report: (AudioCaptureService.Event) -> Void = { reports.append($0) }
    audio.start(old, device: "fixture", language: .automatic) { _ in }
    audio.stop(old, cancel: false)
    audio.deviceFailed(old, report)
    audio.start(current, device: "fixture", language: .automatic) { _ in }
    audio.deviceFailed(old, report)
    XCTAssertTrue(reports.isEmpty)
    audio.deviceFailed(current, report)
    audio.deviceFailed(current, report)
    XCTAssertEqual(reports.count, 1)
    guard case .failed = reports.first else { return XCTFail("Missing current device failure") }
  }

  func testDriverTimeoutRetiresHeldReleasedAndStoppingSessions() throws {
    for phase in ["opening", "released", "closing"] {
      let f = Fixture()
      let c = f.makeController(driverTimeout: .milliseconds(80))
      defer { c.shutdown() }
      XCTAssertTrue(c.handle(.start))
      let stale = try XCTUnwrap(f.sessions.first?.1)
      if phase == "closing" { stale(.started) }
      if phase != "opening" {
        f.seconds += 1
        XCTAssertTrue(c.handle(.finish))
        stale(.started) // A late startup acknowledgement must not disarm the stop timeout.
        XCTAssertTrue(c.handle(.start))
      }
      let deadline = DispatchTime.now() + 3
      while f.displayedErrors.isEmpty && DispatchTime.now() < deadline {
        RunLoop.main.run(until: Date().addingTimeInterval(0.005))
      }
      XCTAssertEqual(f.displayedErrors, [.microphoneError])
      XCTAssertEqual(f.stops.map(\.1), phase == "opening" ? [true] : [false, true])
      XCTAssertEqual(f.sessions.count, 1)
      XCTAssertTrue(c.handle(.start))
      let fresh = try XCTUnwrap(f.sessions.last?.1)
      stale(.started)
      stale(.stopped)
      stale(.final("Late", language: .english))
      stale(.failed)
      XCTAssertEqual(f.status.last, .connecting)
      fresh(.started)
      f.seconds += 0.4
      XCTAssertTrue(c.handle(.finish))
      fresh(.stopped)
      fresh(.final("Снова", language: .russian))
      XCTAssertEqual(f.manualText, ["Снова"])
    }
  }

  func testDriverDeadlineDoesNotLimitListeningOrRecognition() throws {
    let f = Fixture()
    let c = f.makeController(driverTimeout: .milliseconds(60))
    defer { c.shutdown() }
    XCTAssertTrue(c.handle(.start))
    let send = try XCTUnwrap(f.sessions.first?.1)
    send(.draft("Early", language: .english))
    send(.started)
    RunLoop.main.run(until: Date().addingTimeInterval(0.12))
    XCTAssertEqual(f.status.last, .listening)
    XCTAssertEqual(f.draftLanguages, [.english])
    f.seconds += 120
    XCTAssertTrue(c.handle(.finish))
    send(.stopped)
    RunLoop.main.run(until: Date().addingTimeInterval(0.12))
    XCTAssertEqual(f.status.last, .processing)
    send(.final("Complete"))
    XCTAssertEqual(f.stops.map(\.1), [false])
    XCTAssertEqual(f.manualText, ["Complete"])
  }

  func testBlockedCaptureBoundsRetriesAndNeverBlocksShutdown() {
    let blocked = DispatchQueue(label: "DickTator.test.hung-input")
    let audio = AudioCaptureService(captureTarget: blocked)
    blocked.suspend()
    var replies = [AudioCaptureService.Event]()
    for _ in 0..<22 {
      let id = UUID()
      audio.start(id, device: "fixture", language: .english) { replies.append($0) }
      audio.stop(id, cancel: false)
    }
    let returned = DispatchSemaphore(value: 0)
    DispatchQueue.global().async {
      audio.shutdown()
      returned.signal()
    }
    XCTAssertEqual(returned.wait(timeout: .now() + 2), .success)
    RunLoop.main.run(until: Date().addingTimeInterval(0.05))
    XCTAssertEqual(replies.count, 20)
    for event in replies {
      guard case .failed = event else { XCTFail("Accepted extra blocked request"); break }
    }
    blocked.resume()
    let deadline = DispatchTime.now() + 3
    while replies.count < 22 && DispatchTime.now() < deadline {
      RunLoop.main.run(until: Date().addingTimeInterval(0.005))
    }
    XCTAssertEqual(replies.count, 22)
    for event in replies.suffix(2) {
      guard case .final("", nil) = event else { XCTFail("Started a retired request"); break }
    }
  }

  func testAutomaticDictationKeepsThePreferenceWhenDraftLanguageChanges() throws {
    let name = "DickTator.test." + UUID().uuidString
    let prefs = try XCTUnwrap(UserDefaults(suiteName: name))
    defer { prefs.removePersistentDomain(forName: name) }
    let f = Fixture()
    f.settings = SettingsStore(prefs)
    f.settings.automaticInsertion = false
    let c = f.makeController()
    defer { c.shutdown() }
    XCTAssertEqual(f.settings.language, .automatic)
    XCTAssertTrue(c.handle(.start))
    let send = try XCTUnwrap(f.sessions.first?.1)
    send(.draft(nil, language: .english))
    XCTAssertEqual(f.draftLanguages, [.english])
    send(.draft("Hello", language: .english))
    send(.draft(nil, language: .russian))
    send(.draft("Привет", language: .russian))
    XCTAssertEqual(f.draftLanguages, [.english, .english, .russian, .russian])
    XCTAssertEqual(f.settings.language, .automatic)
    XCTAssertTrue(c.handle(.cancel))
    send(.draft("Late", language: .english))
    send(.draft(nil, language: .english))
    XCTAssertEqual(f.draftLanguages.count, 4)
    for language in [Language.russian, .english] {
      f.settings.language = language
      XCTAssertEqual(SettingsStore(prefs).language, language)
      XCTAssertTrue(c.handle(.start))
      XCTAssertTrue(c.handle(.cancel))
    }
    XCTAssertEqual(f.speechLanguages, [.automatic, .russian, .english])
    XCTAssertEqual(f.displayedLanguages, [tr("Авто", "Auto"), "RU", "EN"])
    f.settings.language = .automatic
    XCTAssertEqual(SettingsStore(prefs).language, .automatic)
  }

  func testManualModeNeverProbesFocusAndRemembersTheChoice() throws {
    let name = "DickTator.test." + UUID().uuidString
    let prefs = try XCTUnwrap(UserDefaults(suiteName: name))
    defer { prefs.removePersistentDomain(forName: name) }
    let f = Fixture()
    f.settings = SettingsStore(prefs)
    XCTAssertTrue(f.settings.automaticInsertion)
    f.settings.automaticInsertion = false
    XCTAssertFalse(SettingsStore(prefs).automaticInsertion)
    let c = f.makeController()
    defer { c.shutdown() }
    f.release(c)
    let send = try XCTUnwrap(f.sessions.first?.1)
    send(.final("Привет!"))
    XCTAssertEqual(f.focusChecks, 0)
    XCTAssertEqual(f.manualText, ["Привет!"])
    XCTAssertEqual(f.status.last, .manual)
  }

  func testSilenceCanBeRetriedAndDoesNotInsert() throws {
    let f = Fixture()
    let c = f.makeController()
    defer { c.shutdown() }
    f.release(c)
    let first = try XCTUnwrap(f.sessions.first?.1)
    first(.final(" "))
    XCTAssertEqual(f.status.last, .noSpeech)
    XCTAssertTrue(f.manualText.isEmpty)
    f.release(c)
    first(.final("Старая фраза"))
    let next = try XCTUnwrap(f.sessions.last?.1)
    next(.final("Новая фраза"))
    XCTAssertEqual(f.manualText, ["Новая фраза"])
  }

  func testSecondHoldStartsOnceAfterInsertionOrSilence() throws {
    for first in ["Привет 👋", ""] {
      let f = Fixture()
      let field = Field()
      f.field = field
      let c = f.makeController()
      defer { c.shutdown() }
      f.release(c)
      let emit = try XCTUnwrap(f.sessions.first?.1)
      XCTAssertTrue(c.handle(.start))
      XCTAssertFalse(c.handle(.start))
      XCTAssertEqual(f.status.last, .processing)
      XCTAssertEqual(f.sessions.count, 1)
      f.seconds += 0.749
      emit(.final(first))
      XCTAssertEqual(field.resumedAfter, [first.isEmpty ? nil : first])
      XCTAssertEqual(f.sessions.count, 2)
      XCTAssertEqual(f.status.last, .connecting)
      emit(.final("Запоздалый текст"))
      emit(.failed)
      let next = try XCTUnwrap(f.sessions.last?.1)
      next(.started)
      XCTAssertEqual(f.status.last, .listening)
      f.seconds += 0.5
      XCTAssertTrue(c.handle(.finish))
      next(.final("Hello!"))
      XCTAssertEqual(field.inserted, first.isEmpty ? ["Hello!"] : [first, "Hello!"])
      XCTAssertEqual(f.status.last, .ready)
    }
  }

  func testDeferredPhrasesSeparateOnlyAtWordBoundaries() {
    let f = Fixture()
    let field = Field()
    f.field = field
    let c = f.makeController()
    defer { c.shutdown() }
    let positive = "Яz7.,!?:;…»”)".map { ("Раз" + String($0), "Hello", true) }
    let starts = "Аz7«“(".map { ("One", String($0) + "тест", true) }
    for (first, second, space) in positive + starts + [
      ("Привет, как дела?", "Hello, how are you?", true),
      ("Слово-", "часть", false), ("One", ", two", false),
      ("(", "Hello", false), ("Привет", "!", false), ("🙂", "Hi", false),
    ] {
      f.release(c)
      XCTAssertTrue(c.handle(.start))
      f.sessions.last?.1(.final(first))
      f.seconds += 0.5
      XCTAssertTrue(c.handle(.finish))
      f.sessions.last?.1(.final(second))
      XCTAssertEqual(Array(field.inserted.suffix(2)), [first, (space ? " " : "") + second])
      XCTAssertEqual(f.status.last, .ready)
    }
    // A separate gesture after processing completes starts a fresh phrase.
    for text in ["One.", "Two."] {
      f.release(c)
      f.sessions.last?.1(.final(text))
    }
    XCTAssertEqual(Array(field.inserted.suffix(2)), ["One.", "Two."])
  }

  func testConfirmedContinuationIncludesSpaceInCaretButNeverInManualCopy() throws {
    for outcome in [TextInsertionService.Result.manual, .verify] {
      let f = Fixture()
      let field = Field()
      f.field = field
      let c = f.makeController()
      defer { c.shutdown() }
      XCTAssertTrue(c.handle(.start))
      for text in ["Привет?", "Hello!"] {
        f.seconds += 0.5
        XCTAssertTrue(c.handle(.finish))
        XCTAssertTrue(c.handle(.start))
        f.sessions.last?.1(.final(text))
      }
      XCTAssertEqual(field.resumedAfter, ["Привет?", " Hello!"])
      XCTAssertTrue(matchesDictationSelection(NSRange(location: 7, length: 0),
        NSRange(location: 14, length: 0), after: " Hello!"))
      field.deferConfirmation = true
      f.seconds += 0.5
      XCTAssertTrue(c.handle(.finish))
      f.sessions.last?.1(.final("Три."))
      let respond = try XCTUnwrap(field.confirm)
      respond(outcome)
      XCTAssertEqual(field.inserted, ["Привет?", " Hello!", " Три."])
      XCTAssertEqual(f.manualText, ["Три."])
    }
  }

  func testSecondHoldWaitsForConfirmationWithoutReplacingAnUncertainResult() throws {
    for outcome in [TextInsertionService.Result.inserted, .verify, .manual] {
      let f = Fixture()
      let field = Field()
      field.deferConfirmation = true
      f.field = field
      let c = f.makeController()
      defer { c.shutdown() }
      f.release(c)
      f.sessions.first?.1(.final("One", language: .english))
      let confirm = try XCTUnwrap(field.confirm)
      XCTAssertTrue(c.handle(.start))
      XCTAssertEqual(f.sessions.count, 1)
      f.seconds += 0.5
      confirm(outcome)
      confirm(.inserted)
      XCTAssertEqual(field.inserted, ["One"])
      XCTAssertEqual(f.sessions.count, outcome == .inserted ? 2 : 1)
      if outcome != .inserted {
        XCTAssertEqual(f.manualText, ["One"])
        XCTAssertEqual(f.manualLanguages, [.english])
        XCTAssertEqual(f.retryHints, [outcome == .manual])
        XCTAssertEqual(f.status.last, outcome == .manual ? .manual : .verify)
      }
    }
  }

  func testManualSecondHoldKeepsTheFirstTextWithoutInspectingFocus() {
    let f = Fixture()
    f.settings.automaticInsertion = false
    let c = f.makeController()
    defer { c.shutdown() }
    f.release(c)
    XCTAssertTrue(c.handle(.start))
    f.sessions.first?.1(.final("One"))
    XCTAssertEqual(f.sessions.count, 1)
    XCTAssertEqual(f.focusChecks, 0)
    XCTAssertEqual(f.manualText, ["One"])
    XCTAssertEqual(f.retryHints, [true])
    XCTAssertFalse(c.handle(.finish))
    XCTAssertEqual(f.status.last, .manual)
  }

  func testDeferredStartRejectsChangesIncludingThoseDuringFocusValidation() {
    let changes: [(Fixture, DictationController, Field) -> Void] = [
      { f, _, _ in f.seconds += 0.75 },
      { f, _, _ in f.held = false },
      { f, _, _ in f.allowed = false },
      { f, _, _ in f.studioBusy = true },
      { f, _, _ in f.settings.device = "USB" },
      { f, _, _ in f.settings.language = .russian; f.settings.language = .automatic },
      { f, _, _ in f.settings.automaticInsertion = false },
      { f, _, _ in f.settings.shortcut = .leftOption },
      { _, c, _ in c.invalidateTarget() },
      { _, c, _ in c.cancelDeferred() },
      { _, c, _ in XCTAssertTrue(c.handle(.finish)) },
      { _, c, _ in XCTAssertTrue(c.handle(.cancel)) },
      { _, _, field in field.available = false },
      { f, _, field in field.duringCheck = { [weak f] in f?.held = false } },
      { f, _, field in field.duringCheck = { [weak f] in f?.seconds += 0.8 } },
    ]
    for change in changes {
      let f = Fixture()
      let field = Field()
      f.field = field
      let c = f.makeController()
      defer { c.shutdown() }
      f.release(c)
      XCTAssertTrue(c.handle(.start))
      change(f, c, field)
      f.sessions.first?.1(.final(""))
      XCTAssertEqual(f.sessions.count, 1)
      XCTAssertTrue(field.inserted.isEmpty)
    }
  }

  func testLoadingAcceptsOnlyHeldPressInTheSamePermittedField() throws {
    for scenario in ["held", "missing", "released", "focus", "manual", "denied", "unload", "studio", "old"] {
      let f = Fixture()
      f.deferLoad = true
      f.field = scenario == "missing" ? nil : Field()
      f.settings.automaticInsertion = scenario != "manual"
      let c = f.makeController()
      defer { c.shutdown() }
      let finish = try XCTUnwrap(f.deferredLoads.popLast())
      let queued = scenario != "missing" && scenario != "manual"
      XCTAssertTrue(c.loading)
      XCTAssertEqual(c.handle(.start), queued)
      XCTAssertEqual(f.visible, queued)
      XCTAssertTrue(f.sessions.isEmpty)
      switch scenario {
      case "released": XCTAssertTrue(c.handle(.finish))
      case "focus": c.invalidateTarget()
      case "manual": XCTAssertEqual(f.focusChecks, 0)
      case "denied": f.allowed = false
      case "unload": c.unload()
      case "studio": f.studioBusy = true
      case "old": f.seconds += 0.75
      default: break
      }
      finish(true)
      XCTAssertFalse(c.loading)
      XCTAssertEqual(f.sessions.count, scenario == "held" ? 1 : 0)
      XCTAssertEqual(f.visible, scenario == "held")
      if scenario == "held" {
        XCTAssertEqual(f.status.last, .connecting)
        f.sessions.first?.1(.started)
        XCTAssertEqual(f.status.last, .listening)
      }
    }
  }

  func testNextPressOnlyFollowsTheInsertionCaretInUTF16() {
    let original = NSRange(location: 3, length: 5)
    XCTAssertTrue(matchesDictationSelection(original, original, after: nil))
    XCTAssertTrue(matchesDictationSelection(original, NSRange(location: 6, length: 0), after: "a👋"))
    XCTAssertFalse(matchesDictationSelection(original, original, after: "a👋"))
    XCTAssertFalse(matchesDictationSelection(original, NSRange(location: 5, length: 0), after: "a👋"))
    XCTAssertFalse(matchesDictationSelection(nil, nil, after: nil))
    XCTAssertFalse(matchesDictationSelection(NSRange(location: Int.max - 1, length: 0), original, after: "Hi"))
  }

  func testInterruptedSecondShortcutCannotCancelPendingResult() throws {
    let f = Fixture()
    let c = f.makeController()
    defer { c.shutdown() }
    f.release(c)
    let send = try XCTUnwrap(f.sessions.first?.1)
    XCTAssertEqual(f.status.last, .processing)
    // Interrupting the second hold cancels only that reservation.
    var keys = KeyGesture()
    XCTAssertTrue(c.handle(keys.change([61], shortcut: .rightOption)))
    XCTAssertTrue(c.handle(keys.interrupt()))
    XCTAssertEqual(f.sessions.count, 1)
    XCTAssertEqual(f.stops.map { $0.1 }, [false])
    XCTAssertEqual(f.status.last, .processing)
    send(.final("Результат первой фразы"))
    XCTAssertEqual(f.manualText, ["Результат первой фразы"])
    XCTAssertEqual(f.retryHints, [false])
    send(.final("Запоздалый результат"))
    XCTAssertEqual(f.manualText.count, 1)
  }

  func testOldDismissCannotHideNewRecording() throws {
    let f = Fixture()
    let c = f.makeController()
    defer { c.shutdown() }
    f.release(c)
    let send = try XCTUnwrap(f.sessions.first?.1)
    send(.final("Первая"))
    let staleDismiss = try XCTUnwrap(f.lastDismiss)
    c.handle(.start)
    XCTAssertEqual(f.status.last, .connecting)
    staleDismiss()
    XCTAssertTrue(f.visible)
    XCTAssertEqual(f.status.last, .connecting)
    f.sessions.last?.1(.started)
    XCTAssertEqual(f.status.last, .listening)
    XCTAssertTrue(c.handle(.cancel))
    XCTAssertFalse(f.visible)
    XCTAssertEqual(f.status.last, .ready)
  }

  func testQuickTapAndLateEvents() throws {
    let f = Fixture()
    let c = f.makeController()
    defer { c.shutdown() }
    f.release(c, after: 0.06)
    XCTAssertEqual(f.stops.map { $0.1 }, [true])
    XCTAssertEqual(f.status.last, .ready)
    let stale = try XCTUnwrap(f.sessions.first?.1)
    f.release(c)
    stale(.started)
    stale(.failed)
    stale(.final("Пропустить"))
    XCTAssertEqual(f.status.last, .processing)
    let fresh = try XCTUnwrap(f.sessions.last?.1)
    fresh(.started)
    XCTAssertEqual(f.status.last, .processing)
    XCTAssertEqual(f.listeningCount, 0)
    fresh(.final("Вторая\nстрока"))
    XCTAssertEqual(f.manualText, ["Вторая строка"])
  }

  func testPermissionLossDiscardsPendingText() throws {
    let f = Fixture()
    let c = f.makeController()
    defer { c.shutdown() }
    f.release(c)
    let send = try XCTUnwrap(f.sessions.first?.1)
    f.allowed = false
    send(.final("Не вставлять"))
    c.handle(.start)
    XCTAssertEqual(f.sessions.count, 1)
    XCTAssertEqual(f.status.last, .ready)
    XCTAssertTrue(f.manualText.isEmpty)
    XCTAssertFalse(f.visible)
  }

  func testUnloadingCancelsProcessingAndRejectsLateResultsAfterReload() throws {
    let f = Fixture()
    let c = f.makeController()
    defer { c.shutdown() }
    f.release(c)
    let stale = try XCTUnwrap(f.sessions.first?.1)
    c.unload()
    c.unload()
    XCTAssertEqual(f.unloads, 1)
    XCTAssertFalse(c.loaded)
    XCTAssertFalse(f.visible)
    XCTAssertFalse(c.handle(.start))
    c.load { XCTAssertTrue($0) }
    XCTAssertTrue(c.handle(.start))
    stale(.final("Пропустить"))
    XCTAssertTrue(f.manualText.isEmpty)
    XCTAssertEqual(f.status.last, .connecting)
  }

  func testRevokedInFlightLoadCannotReactivateTheShortcut() throws {
    let f = Fixture()
    f.deferLoad = true
    let c = f.makeController()
    defer {
      f.deferredLoads.removeAll()
      c.shutdown()
    }
    let stale = try XCTUnwrap(f.deferredLoads.first)
    c.unload()
    var completed = false
    c.load { completed = $0 }
    stale(true)
    XCTAssertFalse(c.loaded)
    XCTAssertFalse(c.handle(.start))
    XCTAssertFalse(completed)
    XCTAssertEqual(f.unloads, 1)
    let current = try XCTUnwrap(f.deferredLoads.last)
    current(true)
    XCTAssertTrue(c.loaded)
    XCTAssertTrue(completed)
    XCTAssertTrue(c.handle(.start))
  }

  func testExplicitCancellationStillDiscardsProcessingOnSleep() throws {
    let f = Fixture()
    let c = f.makeController()
    defer { c.shutdown() }
    f.release(c)
    let send = try XCTUnwrap(f.sessions.first?.1)
    c.cancel()
    send(.final("Не вставлять после блокировки"))
    XCTAssertTrue(f.manualText.isEmpty)
    XCTAssertEqual(f.status.last, .ready)
    XCTAssertFalse(f.visible)
  }

  func testCanRetryImmediatelyAfterMicrophoneFailure() throws {
    let f = Fixture()
    let c = f.makeController()
    defer { c.shutdown() }
    XCTAssertTrue(c.handle(.start))
    let stale = try XCTUnwrap(f.sessions.first?.1)
    stale(.failed)
    XCTAssertEqual(f.status.last, .microphoneError)
    XCTAssertEqual(f.displayedErrors, [.microphoneError])
    XCTAssertFalse(c.handle(.finish))
    f.seconds += 0.3
    XCTAssertTrue(c.handle(.start))
    stale(.failed)
    XCTAssertEqual(f.sessions.count, 2)
    XCTAssertEqual(f.listeningCount, 0)
    XCTAssertEqual(f.status.last, .connecting)
    f.sessions.last?.1(.started)
    XCTAssertEqual(f.status.last, .listening)
    XCTAssertTrue(c.handle(.cancel))
  }

  func testDetectorErrorAllowsManualRetryWithoutReportingAMicrophoneFailure() throws {
    let name = "DickTator.test." + UUID().uuidString
    let prefs = try XCTUnwrap(UserDefaults(suiteName: name))
    defer { prefs.removePersistentDomain(forName: name) }
    let f = Fixture()
    f.settings = SettingsStore(prefs)
    f.settings.automaticInsertion = false
    let c = f.makeController()
    defer { c.shutdown() }
    XCTAssertTrue(c.handle(.start))
    let stale = try XCTUnwrap(f.sessions.first?.1)
    stale(.modelError)
    stale(.started)
    stale(.failed)
    XCTAssertEqual(f.status.last, .modelError)
    XCTAssertEqual(f.displayedErrors, [.modelError])
    XCTAssertEqual(f.stops.map(\.1), [true])
    XCTAssertFalse(c.handle(.finish))
    XCTAssertTrue(c.loaded)
    f.settings.language = .english
    f.release(c)
    stale(.modelError)
    XCTAssertEqual(f.speechLanguages, [.automatic, .english])
    XCTAssertEqual(f.status.last, .processing)
    f.sessions.last?.1(.final("Hello"))
    XCTAssertEqual(f.manualText, ["Hello"])
    XCTAssertEqual(f.focusChecks, 0)
  }

  func testModelFailureStillPreventsRecording() {
    let f = Fixture()
    f.modelAvailable = false
    let c = f.makeController()
    defer { c.shutdown() }
    XCTAssertFalse(c.handle(.start))
    XCTAssertEqual(f.status.last, .modelError)
    XCTAssertTrue(f.sessions.isEmpty)
    XCTAssertFalse(f.visible)
  }
}
