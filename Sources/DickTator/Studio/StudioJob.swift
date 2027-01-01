import AVFoundation
import AppKit
import Combine
import Core
import Foundation
import UniformTypeIdentifiers

struct StudioLane: Identifiable, Equatable {
  let id = UUID()
  let microphone: Bool
  var source: StudioSource?
  var language: Language
  var percent: UInt16 = 100
  var muted = false

  func allowsApp(_ app: OutputProcess, in lanes: [Self]) -> Bool {
    !microphone && !lanes.contains {
      $0.id != id && ($0.source == .system || StudioSource.sameSelection($0.source, .application(app)))
    }
  }

  func title(_ inputs: [Microphone]) -> String {
    switch source {
    case .microphone(let uid):
      if uid.isEmpty { return tr("Системный микрофон", "System microphone") }
      return inputs.first(where: { $0.uid == uid })?.name ?? tr("Микрофон недоступен", "Microphone unavailable")
    case .application(let app): return app.title
    case .system: return tr("Весь звук Mac", "All Mac audio")
    case nil:
      return microphone ? tr("Микрофон выключен", "Microphone off") : tr("Выбрать приложение", "Choose app")
    }
  }
}

@MainActor final class StudioJob: ObservableObject {
  private static let subtitleKey = "studio.file.subtitleLanguage"
  // The additional app lane is created on demand and always starts in Auto.
  private static let inputSlots = ["mic", "app"]
  let page: StudioPage
  let preferences: UserDefaults
  private var lastMicrophoneUID = ""
  @Published var lanes: [StudioLane]
  @Published var mics = [Microphone]()
  @Published var processes = [OutputProcess]()
  @Published private var speechLanguage: Language
  @Published private var textLanguage: Language
  @Published var translate: Bool
  @Published var floating: Bool {
    didSet {
      guard floating != oldValue else { return }
      schedulePoll()
      stateChanged()
    }
  }
  @Published var output: URL
  @Published var file: URL?
  @Published private(set) var mediaTracks = [StudioMediaTrack]()
  @Published private(set) var selectedTrack: UInt32?
  @Published private(set) var probing = false
  @Published var input = "" { didSet { detectLanguage() } }
  @Published var automaticLanguage = true { didSet { detectLanguage() } }
  @Published var snapshot = StudioSnapshot() {
    didSet {
      // A dismissed warning stays closed through meter updates. Recheck at
      // completion, since the final pass may have filled the missing phrases.
      guard snapshot.translationIssue != oldValue.translationIssue ||
        (snapshot.translationIssue != nil && snapshot.done && !oldValue.done) else { return }
      translationWarning = snapshot.translationIssue?.isEmpty == false
        ? tr("Часть фраз без перевода. Проверь модели.",
             "Some phrases lack a translation. Check the models.") : nil
    }
  }
  @Published var history = [StudioSnapshot.Cue]()
  @Published private(set) var expanded = false
  @Published var query = "" { didSet { if oldValue != query { search() } } }
  @Published private(set) var matches: [Int]?
  @Published private(set) var locatedRow: Int?
  @Published private(set) var noMatchOnTrack = false
  @Published private(set) var editing: Int?
  @Published private(set) var corrections: [Int: StudioCorrection] = [:]
  @Published private(set) var translationProgress: String?
  @Published var levels = [Int]()
  @Published var tracks = [StudioTrack]()
  @Published var running = false {
    didSet {
      if !running, let pendingInputs {
        self.pendingInputs = nil
        updateInputs(pendingInputs)
      }
    }
  }
  @Published var stopping = false
  @Published var saving = false
  @Published private(set) var wavProgress: Int?
  @Published var message = ""
  @Published private var translationWarning: String?
  @Published private(set) var confirmation = ""
  @Published private(set) var wavFolder: URL?
  @Published var error = ""
  @Published var copied: Bool?
  @Published private(set) var positionMs = 0
  @Published var waveform = [[UInt8]]()
  private var waveformTask: Task<Void, Never>?
  @Published private(set) var solo = -1
  @Published private(set) var playing = false
  @Published private(set) var playbackError = ""

  var stateChanged: () -> Void = {}
  var canStart: () -> Bool = { true }
  var mayPlay: () -> Bool = { true }
  var isProject: Bool { page == .file && file?.pathExtension.lowercased() == "dicktator" }
  var isSubtitle: Bool { page == .file && ["srt", "vtt"].contains(file?.pathExtension.lowercased() ?? "") }
  var supportsAutomaticLanguage: Bool {
    page.streams || (page == .file && !isSubtitle && !isProject)
  }
  var languageOptions: [Language] { supportsAutomaticLanguage ? Language.allCases : Language.explicit }
  // A subtitle's translation direction must not overwrite the speech setting
  // when a user alternates between subtitles and media in the same window.
  var language: Language {
    get { supportsAutomaticLanguage ? speechLanguage : textLanguage }
    set {
      if supportsAutomaticLanguage {
        if speechLanguage != newValue { speechLanguage = newValue }
      } else if newValue != .automatic && textLanguage != newValue {
        textLanguage = newValue
      }
    }
  }
  func sourceLanguage(for cue: StudioSnapshot.Cue) -> Language {
    if tracks.indices.contains(cue.track), let source = Language(rawValue: tracks[cue.track].language),
       source != .automatic { return source }
    return cue.language.flatMap(Language.init(rawValue:)) ?? .automatic
  }
  var canProcessFile: Bool { file != nil && !probing && (isProject || isSubtitle || selectedTrack != nil) }
  var actionTitle: String {
    if page == .text || (isSubtitle && translate) { return tr("Перевести", "Translate") }
    return isProject || isSubtitle ? tr("Открыть", "Open") : tr("Распознать", "Transcribe")
  }
  var fileLabel: String? {
    guard let file else { return nil }
    if isProject && file.lastPathComponent.lowercased() == "session.dicktator" {
      let parent = file.deletingLastPathComponent().lastPathComponent
      if !parent.isEmpty { return parent }
    }
    return file.lastPathComponent
  }
  var reviewable: Bool {
    !running && !isSubtitle && snapshot.done && snapshot.durationMs > 0 && snapshot.restored?.audio != false &&
      ((page == .file && (snapshot.restored != nil || snapshot.progress == 100)) ||
       (page == .record && snapshot.folder != nil))
  }
  // Evaluate the visible rows only. Several speakers can overlap, and a
  // paused playhead should keep its place while the user reads the text.
  func atPlayhead(_ cue: StudioSnapshot.Cue) -> Bool {
    (playing || positionMs > 0) && (solo == -1 || solo == cue.track) &&
      cue.start <= positionMs && positionMs < cue.end && reviewable
  }
  var mayChooseApp: Bool { OutputProcess.supported && !lanes.contains { $0.source == .system } }
  var canSwapApps: Bool {
    guard page.streams, !running, !saving, lanes.count == 3,
          case .application = lanes[1].source, case .application = lanes[2].source else { return false }
    return !StudioSource.sameSelection(lanes[1].source, lanes[2].source)
  }
  var hasResult: Bool { snapshot.count > 0 }
  var needsMicrophonePermission: Bool {
    switch StudioCaptureIssue(rawValue: error) {
    case .noInput, .blocked, .denied: return true
    default: return false
    }
  }
  private var primaryFeedback: String? {
    if !playbackError.isEmpty { return playbackError }
    if !error.isEmpty { return StudioCaptureIssue(rawValue: error)?.message ?? error }
    if !message.isEmpty { return message }
    return confirmation.isEmpty ? nil : confirmation
  }
  var feedback: String? {
    primaryFeedback ?? (snapshot.error.isEmpty ? translationWarning : nil)
  }
  var confirmed: Bool {
    playbackError.isEmpty && error.isEmpty && message.isEmpty && !confirmation.isEmpty
  }
  var hasTranslation: Bool { snapshot.hasTranslation || snapshot.recent.contains { !$0.translated.isEmpty } }
  var capturing: Bool {
    page.streams && running && !stopping && !closing && consent == nil && session != nil
  }
  var preparingAudio: Bool {
    page.streams && running && !stopping && !closing &&
      (consent != nil || (session == nil && capture != nil))
  }
  var preparationHint: String? {
    guard preparingAudio else { return nil }
    if consent != nil {
      return tr("Разреши доступ к микрофону в окне macOS.", "Allow microphone access in the macOS dialog.")
    }
    if lanes.contains(where: { $0.source?.mic == false }) {
      return tr("Подключаю звук. Если macOS запросит доступ, подтверди его в системном окне.",
                "Connecting audio. If macOS asks for access, allow it in the system dialog.")
    }
    return tr("Подключаю микрофон…", "Connecting microphone…")
  }
  var activity: String {
    if consent != nil { return tr("Жду разрешения…", "Waiting for permission…") }
    if stopping || snapshot.finishing { return tr("Завершаю…", "Finishing…") }
    if running && snapshot.paused { return tr("Пауза", "Paused") }
    if running && session == nil && snapshot.durationMs == 0 {
      return page.streams ? tr("Подключаю…", "Connecting…") : tr("Подготовка…", "Preparing…")
    }
    if page.streams && !snapshot.done {
      if lanes.allSatisfy({ $0.source == nil }) { return tr("Нет источников", "No sources") }
      if lanes.allSatisfy({ $0.source == nil || $0.muted }) {
        return running && page == .record
          ? tr("Запись без звука", "Recording muted") : tr("Всё заглушено", "All tracks muted")
      }
    }
    if running && page.streams {
      return page == .record ? tr("Идёт запись", "Recording") : tr("Слушаю", "Listening")
    }
    if running && (page == .text || (isSubtitle && translate)) { return tr("Перевожу…", "Translating…") }
    if running && (isProject || isSubtitle) { return tr("Открываю…", "Opening…") }
    if running { return tr("Распознаю…", "Transcribing…") }
    if snapshot.done {
      if !error.isEmpty { return tr("Обработка прервана", "Processing interrupted") }
      if snapshot.error == "Обработка отменена" { return tr("Отменено", "Canceled") }
      return page == .record ? tr("Запись завершена", "Recording complete") : tr("Готово", "Done")
    }
    return page == .record ? tr("Готов к записи", "Ready to record") : tr("Готов к работе", "Ready")
  }
  var activityLabel: String {
    guard page == .record else { return page.title + " · " + activity }
    if running && snapshot.paused && !stopping && !snapshot.finishing {
      return tr("Запись на паузе", "Recording paused")
    }
    return activity
  }

  private var capture: StudioCapture?
  private let makeCapture: () -> StudioCapture
  private let connectionTimeout: DispatchTimeInterval
  private var connectionTimer: DispatchWorkItem?
  private var player: StudioPlayback?
  private var session: StudioSession?
  private var wav: StudioAudioExport?
  private var timer: Timer?
  private var presented = true
  private var sourceRefresh: Task<Void, Never>?
  private var pendingInputs: [Microphone]?
  private var consent: UUID?
  private var copyTimer: Timer?
  private var searchTask: Task<Void, Never>?
  private var probeTask: Task<Void, Never>?
  private var translationTask: Task<Void, Never>?
  private var closing = false
  private var suppressResults = false
  private var resources: URL?

  // A locked session has no published transcript, search, editor or playback
  // target. Keep the editor and its backing session privately in RAM only.
  // The arrays and dictionary are copy-on-write, including long transcripts.
  private struct SuspendedEdit {
    let session: StudioSession
    let file: URL?
    let media: [StudioMediaTrack]
    let selected: UInt32?
    let snapshot: StudioSnapshot
    let tracks: [StudioTrack]
    let history: [StudioSnapshot.Cue]
    let index: Int
    let changes: [Int: StudioCorrection]
    let position, solo: Int
    let query: String
    var error: String
  }
  private var suspendedEdit: SuspendedEdit?
  var hasSuspendedEdits: Bool { suspendedEdit != nil }

  init(_ page: StudioPage, preferences: UserDefaults = .standard,
       resources: URL? = Bundle.main.resourceURL, connectionTimeout: DispatchTimeInterval = .seconds(20),
       makeCapture: @escaping () -> StudioCapture = { StudioCapture() }) {
    self.page = page
    self.makeCapture = makeCapture
    self.connectionTimeout = connectionTimeout
    self.preferences = preferences
    self.resources = resources
    func saved(_ key: String) -> Language? {
      preferences.string(forKey: key).flatMap(Language.init(rawValue:))
    }
    let previous = saved("studio.\(page.rawValue).language") ?? .automatic
    speechLanguage = previous
    let direction = page == .file ? saved(Self.subtitleKey) ?? previous : previous
    textLanguage = direction == .automatic ? .russian : direction
    lanes = Self.inputSlots.map { slot in
      let microphone = slot == "mic"
      // Older versions shared both values between recording and captions.
      let language = page.streams
        ? saved("studio.\(page.rawValue).\(slot)") ?? saved("studio.\(slot)") ?? .automatic
        : .automatic
      return StudioLane(microphone: microphone, source: microphone ? .microphone("") : nil,
                        language: language)
    }
    translate = page == .text || (preferences.object(forKey: "studio.\(page.rawValue).translate") as? Bool ?? true)
    floating = page == .live
    if let stored = preferences.url(forKey: "studio.folder") {
      output = stored
    } else {
      output = URL.musicDirectory.appending(path: "DickTator", directoryHint: .isDirectory)
    }
  }

  func refresh() {
    refresh(using: { (Microphone.available(), OutputProcess.available()) })
  }

  // Keep the current track labels stable during capture. A hot-plug still
  // updates the picker as soon as capture stops, even without reopening it.
  func updateInputs(_ devices: [Microphone]) {
    if running { pendingInputs = devices }
    else if mics != devices { mics = devices }
  }

  func refresh(using discover: @escaping @Sendable () -> ([Microphone], [OutputProcess])) {
    guard page.streams, !running, sourceRefresh == nil else { return }
    let previous = mics
    sourceRefresh = Task { [weak self] in
      let (devices, apps) = await Task.detached(priority: .userInitiated, operation: discover).value
      guard let self, !Task.isCancelled else { return }
      self.sourceRefresh = nil
      guard !self.running else { return }
      // A hot-plug notification received during discovery takes precedence.
      if self.mics == previous && previous != devices { self.mics = devices }
      if self.processes != apps { self.processes = apps }
    }
  }

  private func cancelRefresh() {
    sourceRefresh?.cancel()
    sourceRefresh = nil
  }

  func trackIndex(before index: Int) -> Int {
    lanes.prefix(index).reduce(0) { count, lane in count + (lane.source == nil ? 0 : 1) }
  }

  func meter(_ lane: StudioLane) -> StudioSnapshot.Meter? {
    guard running, let row = lanes.firstIndex(where: { $0.id == lane.id }),
          lanes[row].source != nil else { return nil }
    let index = trackIndex(before: row)
    guard snapshot.meters.indices.contains(index) else { return nil }
    var meter = snapshot.meters[index]
    if snapshot.paused { meter.level = 0 }
    return meter
  }

  func toggleMicrophone(index: Int) {
    guard page.streams, lanes.indices.contains(index), lanes[index].microphone else { return }
    setSource(lanes[index].source == nil ? .microphone(lastMicrophoneUID) : nil, index: index)
  }

  func swapApps() {
    guard canSwapApps else { return }
    lanes.swapAt(1, 2)
    error = ""
  }

  func setSource(_ source: StudioSource?, index: Int) {
    guard !running, !saving, lanes.indices.contains(index), lanes[index].source != source else { return }
    if let source, source.mic != lanes[index].microphone { return }
    if case .application(let app) = source {
      // The other lane may have changed since this menu opened.
      guard lanes[index].allowsApp(app, in: lanes) else { return }
      if StudioSource.sameSelection(source, lanes[index].source) {
        lanes[index].source = source
        return
      }
    }
    // Keep the UID even if the device disappears while the input is off.
    // Only an explicit selection of the system default has an empty UID.
    if source == nil, case .microphone(let uid) = lanes[index].source {
      lastMicrophoneUID = uid
    }
    lanes[index].source = source
    lanes[index].percent = 100
    lanes[index].muted = false
    if source == .system {
      lanes = [lanes[0], lanes[index]]
    }
    error = ""
  }

  func mix(index: Int, percent: UInt16, muted: Bool) {
    guard page.streams, !saving, lanes.indices.contains(index), lanes[index].source != nil,
          (1...200).contains(percent) else { return }
    let muteChanged = lanes[index].muted != muted
    guard muteChanged || lanes[index].percent != percent else { return }
    if running {
      let track = trackIndex(before: index)
      guard capturing, let session, session.gain(muted ? 0 : percent, track: track) else { return }
    }
    var lane = lanes[index]
    lane.percent = percent
    lane.muted = muted
    lanes[index] = lane
    if running && muteChanged { stateChanged() }
  }

  var initialGain: [UInt16] {
    guard page.streams else { return [] }
    return lanes.filter { $0.source != nil }.map { $0.muted ? 0 : $0.percent }
  }

  func chooseAudio() {
    let panel = NSOpenPanel()
    panel.title = tr("Выбери медиа, субтитры или проект DickTator",
                     "Choose Media, Subtitles, or a DickTator Project")
    panel.canChooseDirectories = false
    panel.allowsMultipleSelection = false
    panel.allowedContentTypes = Self.extensions.compactMap { UTType(filenameExtension: $0) }
    panel.begin { [weak self] response in
      if response == .OK, let url = panel.url { self?.selectAudio(url) }
    }
  }
  static let extensions = [
    "wav", "wave", "flac", "mp3", "m4a", "mp4", "aac", "ogg", "oga", "opus",
    "webm", "aiff", "aif", "caf", "mka", "mkv", "srt", "vtt", "dicktator",
  ]
  func selectAudio(_ url: URL) {
    guard !hasSuspendedEdits, !running, !saving, editing == nil else { return }
    guard url.isFileURL, Self.extensions.contains(url.pathExtension.lowercased()) else {
      error = tr("Выбери медиафайл, субтитры SRT или WebVTT либо проект DickTator.",
                 "Choose a media file, SRT or WebVTT subtitles, or a DickTator project.")
      return
    }
    clear()
    cancelProbe()
    file = url
    error = ""
    guard !isProject, !isSubtitle else { return }
    probing = true
    probeTask = Task { [weak self] in
      let result = await Task.detached(priority: .userInitiated) {
        Result { try StudioSession.tracks(in: url) }
      }.value
      guard let self, !Task.isCancelled, self.file == url else { return }
      self.probing = false
      self.probeTask = nil
      switch result {
      case .success(let streams):
        self.mediaTracks = streams
        if streams.count == 1 { self.chooseTrack(streams[0].id) }
      case .failure(let error):
        self.error = error.localizedDescription
      }
    }
  }

  private func cancelProbe() {
    probeTask?.cancel()
    probeTask = nil
    probing = false
    mediaTracks = []
    selectedTrack = nil
  }

  func chooseTrack(_ id: UInt32) {
    guard !running, !saving, editing == nil, id != selectedTrack,
          mediaTracks.contains(where: { $0.id == id }) else { return }
    // Container tags are shown in the picker. They may be wrong, and must
    // never replace either automatic recognition or an explicit choice.
    clear()
    selectedTrack = id
  }

  private func chooseFolder(_ prompt: String, completion: @escaping (URL) -> Void) {
    let panel = NSOpenPanel()
    panel.canCreateDirectories = true
    panel.canChooseDirectories = true
    panel.canChooseFiles = false
    panel.prompt = prompt
    panel.directoryURL = output
    panel.begin { response in
      if response == .OK, let url = panel.url { completion(url) }
    }
  }
  func setOutputFolder() {
    chooseFolder(tr("Выбрать папку", "Choose Folder")) { [weak self] url in
      guard let self, !self.running else { return }
      self.output = url
      self.preferences.set(url, forKey: "studio.folder")
    }
  }

  func parameters() throws -> (StudioConfig, [StudioSource]) {
    var sources: [StudioSource] = []
    var tracks: [StudioTrack] = []
    let stream = mediaTracks.first { $0.id == selectedTrack }
    if page.streams {
      let selected = lanes.filter { $0.source != nil }
      sources = selected.compactMap(\.source)
      try StudioSource.validateSelection(sources)
      tracks = selected.map {
        StudioTrack(name: $0.title(mics), language: $0.language.rawValue)
      }
    } else {
      if page == .file && !canProcessFile {
        throw StudioError(tr("Выбери файл и укажи дорожку, если их несколько.",
                             "Choose a file and select a track if it has more than one."))
      }
      if page == .text && input.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
        throw StudioError(tr("Введи текст для перевода.", "Enter text to translate."))
      }
      let label = mediaTracks.count > 1 ? stream?.displayLabel : nil
      let name = isSubtitle ? tr("Субтитры", "Subtitles")
        : (page == .file ? tr("Файл", "File") : tr("Текст", "Text"))
      tracks = [StudioTrack(name: label ?? name, language: language.rawValue)]
    }
    // Container tags are hints for very short, ambiguous speech only.
    let automatic = tracks.contains { $0.language == Language.automatic.rawValue }
    let config = StudioConfig(
      mode: page.rawValue, tracks: tracks, translate: translate || page == .text,
      input: file?.path, output: page == .record ? output.path : nil,
      audioTrack: page == .file ? selectedTrack : nil,
      initialGain: initialGain,
      text: page == .text ? input : "",
      fallbackLanguage: automatic ? (stream?.language ?? InterfaceLanguage.current.rawValue) : nil)
    return (config, sources)
  }

  func rememberInputLanguages() {
    guard page.streams else { return }
    for (slot, lane) in zip(Self.inputSlots, lanes) where lane.source != nil {
      preferences.set(lane.language.rawValue, forKey: "studio.\(page.rawValue).\(slot)")
    }
  }

  func start() {
    guard !hasSuspendedEdits, !running, !saving, editing == nil else { return }
    guard canStart() else {
      error = tr("Сначала останови активную запись или диктовку.", "Stop recording or dictating first.")
      return
    }
    error = ""
    do {
      let (config, sources) = try parameters()
      guard let resources else {
        throw StudioError(tr("Не удалось найти ресурсы приложения.", "Couldn’t find the app’s resources."))
      }
      if page.streams { try StudioCapture.checkAvailable(sources) }
      cancelRefresh()
      if sources.contains(where: \.mic) && !PermissionManager.microphone {
        guard AVCaptureDevice.authorizationStatus(for: .audio) == .notDetermined else {
          throw StudioCaptureIssue.blocked
        }
        requestMicrophone(for: sources) { await AVCaptureDevice.requestAccess(for: .audio) }
        return
      }
      if !isProject {
        // Older versions shared one language between audio and subtitles.
        // Preserve that direction before replacing it with a speech choice.
        if page == .file && !isSubtitle && preferences.object(forKey: Self.subtitleKey) == nil {
          preferences.set(textLanguage.rawValue, forKey: Self.subtitleKey)
        }
        let key = isSubtitle ? Self.subtitleKey : "studio.\(page.rawValue).language"
        preferences.set(language.rawValue, forKey: key)
      }
      preferences.set(translate, forKey: "studio.\(page.rawValue).translate")
      rememberInputLanguages()
      clear()
      tracks = config.tracks
      running = true
      snapshot.loading = true
      let capture = makeCapture()
      self.capture = capture
      let deadline = connectionDeadline(for: capture)
      stateChanged()
      capture.start(config: config, sources: sources, resources: resources, deadline: deadline) { [weak self] result in
        guard let self, self.capture === capture else { return }
        self.cancelConnectionTimer()
        switch result {
        case .failure(let error):
          self.snapshot.loading = false
          if !self.stopping { self.error = StudioCaptureIssue.reason(error) }
          self.finished()
        case .success(let session):
          self.session = session
          self.schedulePoll()
          self.poll()
          self.stateChanged()
        }
      }
    } catch {
      self.error = StudioCaptureIssue.reason(error)
    }
  }

  // Only physical startup is timed. A microphone permission dialog precedes
  // this step, and the deadline is independent of the Studio window's lifetime.
  private func connectionDeadline(for capture: StudioCapture) -> DispatchTime? {
    guard page.streams else { return nil }
    let deadline = DispatchTime.now() + connectionTimeout
    let timer = DispatchWorkItem { [weak self, weak capture] in
      guard let self, let capture, self.capture === capture else { return }
      self.cancelPreparation(reason: .timeout)
    }
    connectionTimer = timer
    DispatchQueue.main.asyncAfter(deadline: deadline, execute: timer)
    return deadline
  }

  private func cancelConnectionTimer() {
    connectionTimer?.cancel()
    connectionTimer = nil
  }

  func requestMicrophone(for sources: [StudioSource], authorize: @escaping @MainActor () async -> Bool) {
    guard page.streams, !running, !saving, editing == nil, !hasSuspendedEdits,
          sources.contains(where: \.mic) else { return }
    let token = UUID()
    consent = token
    running = true
    stateChanged()
    Task { [weak self] in
      // Reject a stale application before prompting. The capture queue
      // rechecks the identity after the user answers the system dialog.
      let issue: String?
      do {
        try await Task.detached(priority: .userInitiated) { try StudioSource.validate(sources) }.value
        guard self?.consent == token else { return }
        let granted = await authorize()
        issue = granted ? nil : StudioCaptureIssue.denied.rawValue
      } catch { issue = StudioCaptureIssue.reason(error) }
      guard let self, self.consent == token else { return }
      self.consent = nil
      self.running = false
      self.stateChanged()
      if let issue { self.error = issue }
      else { self.start() }
    }
  }

  func setPresented(_ visible: Bool) {
    guard visible != presented else { return }
    presented = visible
    schedulePoll()
    if visible { poll() }
  }

  // Only throttle UI snapshots. PCM, device watchdogs and the Rust worker run
  // independently at full speed while the app is in the menu bar.
  var snapshotInterval: TimeInterval {
    if !presented && !floating && !stopping { return 0.5 }
    return page.streams ? 0.1 : 0.15
  }

  private func schedulePoll() {
    guard running, !closing, session != nil else { return }
    let interval = snapshotInterval
    guard timer?.timeInterval != interval else { return }
    timer?.invalidate()
    // A local subtitle/project import often completes before the first
    // progress update. Check once earlier without raising the steady rate.
    let opening = isProject || (isSubtitle && !translate)
    let first = Date(timeIntervalSinceNow: opening ? 0.06 : interval)
    let timer = Timer(fire: first, interval: interval, repeats: true) {
      [weak self] _ in Task { @MainActor in self?.poll() }
    }
    timer.tolerance = interval * 0.15
    self.timer = timer
    RunLoop.main.add(timer, forMode: .common)
  }

  private func poll() {
    guard running, !closing, let session else { return }
    do {
      let state = try session.snapshot()
      if suppressResults {
        if state.done { finished() }
        return
      }
      if snapshot != state { snapshot = state }
      if page.streams && !state.paused && !state.done {
        var recent = levels
        if recent.count >= 80 { recent.removeFirst() }
        recent.append(state.meters.reduce(0) { max($0, $1.level) })
        if levels != recent { levels = recent }
      }
      if state.finishing && !stopping { stop() }
      guard state.done else { return }
      if let restored = state.restored { tracks = restored.tracks }
      error = state.error == "Обработка отменена" ? "" : studioMessage(state.error)
      if state.restored?.recovery == true && error.isEmpty {
        message = tr("Запись восстановлена. Последние фразы могут отсутствовать.",
                     "Recording recovered. The last few phrases may be missing.")
      } else if error.isEmpty && state.error.isEmpty,
                let notice = state.completionNotice(for: tracks, streams: page.streams) {
        message = notice
      }
      finished(readHistory: state.count > 0)
    } catch {
      self.error = tr("Не удалось получить результат.", "Couldn’t load the result.")
      // Use the capture boundary even if the snapshot could not be decoded.
      finished()
    }
  }

  func pause() {
    guard capturing, let session else { return }
    session.pause(!snapshot.paused)
    poll()
    stateChanged()
  }
  // A queued Escape must not reach an already active recording or a job
  // left behind when the user switched tabs or closed the window.
  @discardableResult
  func cancelVisiblePreparation() -> Bool {
    presented && cancelPreparation()
  }
  @discardableResult
  private func cancelPreparation(reason: StudioCaptureIssue? = nil) -> Bool {
    guard preparingAudio else { return false }
    if consent != nil {
      consent = nil
      running = false
      stateChanged()
      return true
    }
    guard capture?.cancelPreparation() == true else { return false }
    cancelConnectionTimer()
    capture = nil
    running = false
    clear()
    if let reason { error = reason.rawValue }
    stateChanged()
    return true
  }
  func stop() {
    guard running, !stopping, !cancelPreparation() else { return }
    stopping = true
    capture?.stop()
    schedulePoll()
    stateChanged()
  }
  private func finished(readHistory: Bool = false) {
    guard !closing else { return }
    closing = true
    timer?.invalidate()
    timer = nil
    capture?.stop { [weak self] in
      guard let self else { return }
      self.capture = nil
      guard readHistory, !self.suppressResults, let session = self.session else {
        self.complete()
        return
      }
      // Serializing and decoding a long transcript can block several frames.
      // Hold the job open until completion so lock and quit still suppress it.
      DispatchQueue.global(qos: .userInitiated).async {
        let result = Result { try session.cues() }
        DispatchQueue.main.async {
          if !self.suppressResults {
            switch result {
            case .success(let cues): self.history = cues
            case .failure: self.error = tr("Не удалось получить результат.", "Couldn’t load the result.")
            }
          }
          self.complete()
        }
      }
    }
  }
  private func complete() {
    stopping = false
    running = false
    closing = false
    if suppressResults { clear() }
    else {
      if snapshot.restored != nil { expand() }
      loadWaveform()
    }
    stateChanged()
  }
  func suspend() {
    guard !hasSuspendedEdits else { return }
    // Seal live PCM before touching playback, editors or window state. Let
    // any export already writing a user-requested copy finish privately.
    suppressResults = running || saving
    stop()
    cancelRefresh()
    if let session, let editing, !corrections.isEmpty {
      suspendedEdit = SuspendedEdit(
        session: session, file: file, media: mediaTracks, selected: selectedTrack,
        snapshot: snapshot, tracks: tracks, history: history, index: editing,
        changes: corrections, position: positionMs, solo: solo, query: query, error: error)
      self.session = nil
    }
    clearWaveform()
    pausePlayback()
    endEditing()
    collapse()
    input = ""
    cancelProbe()
    file = nil
    confirmation = ""
    wavFolder = nil
    snapshot = StudioSnapshot()
    history = []
    tracks = []
    levels = []
    message = ""
    error = ""
    if !running && !saving { clear() }
  }

  func resume() {
    guard let edit = suspendedEdit else { return }
    suspendedEdit = nil
    suppressResults = false
    session = edit.session
    file = edit.file
    mediaTracks = edit.media
    selectedTrack = edit.selected
    snapshot = edit.snapshot
    tracks = edit.tracks
    history = edit.history
    positionMs = edit.position
    solo = edit.solo
    expanded = true
    editing = edit.index
    corrections = edit.changes
    query = edit.query
    error = edit.error
    loadWaveform()
    stateChanged()
  }

  func clear() {
    guard !running, !saving else { return }
    clearWaveform()
    pausePlayback()
    endEditing()
    collapse()
    positionMs = 0
    solo = -1
    playbackError = ""
    copyTimer?.invalidate()
    copyTimer = nil
    session = nil
    tracks = []
    history = []
    levels = []
    message = ""
    error = ""
    copied = nil
    confirmation = ""
    wavFolder = nil
    suppressResults = false
    snapshot = StudioSnapshot()
  }

  func expand() {
    guard !running, snapshot.done, hasResult || reviewable, page != .text else { return }
    expanded = true
  }

  func collapse() {
    guard editing == nil else { return }
    expanded = false
    resetLocation()
    query = ""
  }

  var recordingProject: Bool { page == .record || snapshot.restored?.audio == true }

  var searchPending: Bool { searchTask != nil }

  // Locate a visible row without moving the playhead or dropping a filter.
  // The last explicit jump is the target for the Edit command.
  func locate() -> Int? {
    guard expanded, reviewable, editing == nil, !searchPending, let session else { return nil }
    let row = session.nearestRow(at: positionMs, solo: solo, matches: matches)
    locatedRow = row
    noMatchOnTrack = row == nil && solo != -1
    return row
  }

  private func resetLocation() {
    locatedRow = nil
    noMatchOnTrack = false
  }

  func editVisible(at row: Int) {
    if let matches {
      guard matches.indices.contains(row) else { return }
      edit(at: matches[row])
    } else {
      edit(at: row)
    }
  }

  func edit(at index: Int) {
    guard history.indices.contains(index), snapshot.done, page != .text, !running, !saving,
          translationProgress == nil else { return }
    let entering = editing == nil
    resetLocation()
    expand()
    dismissFeedback()
    editing = index
    seek(history[index].start, play: false)
    if entering { stateChanged() }
  }

  var draft: StudioCorrection? {
    guard let i = editing, history.indices.contains(i) else { return nil }
    return corrections[i] ?? StudioCorrection(index: i, original: history[i].original,
                                               translated: history[i].translated)
  }

  func update(_ field: WritableKeyPath<StudioCorrection, String>, value: String) {
    guard !saving, translationProgress == nil, var edit = draft else { return }
    edit[keyPath: field] = value
    apply(edit)
  }

  func correctLanguage(_ language: Language, at index: Int) {
    guard !saving, translationProgress == nil, language != .automatic,
          var edit = draft, edit.index == index else { return }
    let cue = history[index]
    guard let original = cue.language, tracks.indices.contains(cue.track),
          tracks[cue.track].language == Language.automatic.rawValue else { return }
    // A language correction must never discard a manually written translation.
    edit.language = language.rawValue == original ? nil : language.rawValue
    apply(edit)
  }

  private func apply(_ edit: StudioCorrection) {
    corrections[edit.index] = edit.changed(from: history[edit.index]) ? edit : nil
    error = ""
  }

  func resetPhrase() {
    guard !saving, translationProgress == nil, let i = editing else { return }
    corrections[i] = nil
    error = ""
  }

  private func cancelTranslation() {
    translationTask?.cancel()
    translationTask = nil
    translationProgress = nil
  }

  func translateGaps() {
    guard !saving, let session, let resources, editing != nil else { return }
    if translationProgress != nil { cancelTranslation(); return }
    if let bad = corrections.values.first(where: {
      $0.original.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
    }) {
      edit(at: bad.index)
      error = tr("Введи текст оригинала.", "Enter the original text.")
      return
    }
    dismissFeedback()
    do {
      let job = try session.suggest(Array(corrections.values),
                                    models: resources.appendingPathComponent("Translations"))
      translationProgress = tr("Остановить", "Stop")
      translationTask = Task { [weak self] in
        while !Task.isCancelled && self != nil {
          do {
            let status = try job.poll()
            if status.done {
              self?.accept(status)
              return
            }
            let label = tr("Стоп", "Stop") + " · \(status.completed) / \(status.total)"
            if self?.translationProgress != label { self?.translationProgress = label }
          } catch {
            self?.error = tr("Не удалось получить перевод.", "Couldn’t load the translation.")
            self?.cancelTranslation()
            return
          }
          try? await Task.sleep(nanoseconds: 100_000_000)
        }
      }
    } catch { self.error = error.localizedDescription }
  }

  private func accept(_ status: StudioSuggestions.Status) {
    cancelTranslation()
    guard editing != nil else { return }
    guard status.error.isEmpty else { error = studioMessage(status.error); return }
    var next = corrections
    for item in status.suggestions where history.indices.contains(item.index) {
      let cue = history[item.index]
      var edit = corrections[item.index] ?? StudioCorrection(
        index: item.index, original: cue.original, translated: cue.translated)
      edit.translated = item.translated
      next[item.index] = edit.changed(from: cue) ? edit : nil
    }
    corrections = next
    confirmation = tr("Заполнено переводов · \(status.suggestions.count) из \(status.total)",
                      "Translations added · \(status.suggestions.count) of \(status.total)")
  }

  func endEditing() {
    guard editing != nil else { return }
    cancelTranslation()
    dismissFeedback()
    pausePlayback()
    editing = nil
    corrections.removeAll()
    stateChanged()
  }

  func saveCorrections() {
    guard let session, editing != nil, !saving, translationProgress == nil, !corrections.isEmpty else { return }
    if recordingProject { persistCorrections(to: nil) }
    else {
      chooseFolder(tr("Сохранить копию", "Save a Copy")) { [weak self] url in
        guard let self, self.session === session else { return }
        self.persistCorrections(to: url)
      }
    }
  }

  func persistCorrections(to folder: URL?) {
    guard let session, editing != nil, !saving, translationProgress == nil, !corrections.isEmpty else { return }
    let edits = Array(corrections.values)
    if let empty = edits.first(where: { $0.original.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty }) {
      edit(at: empty.index)
      error = tr("Введи текст оригинала.", "Enter the original text.")
      return
    }
    pausePlayback()
    dismissFeedback()
    saving = true
    stateChanged()
    DispatchQueue.global(qos: .userInitiated).async {
      let result = Result {
        try session.revise(edits, destination: folder)
        return (try session.snapshot(), try session.cues())
      }
      DispatchQueue.main.async {
        self.saving = false
        if self.suppressResults {
          // The user explicitly started Save Copy before locking. Never
          // resurrect committed edits, and never lose a failed writer's draft.
          switch result {
          case .success: self.suspendedEdit = nil
          case .failure(let error): self.suspendedEdit?.error = error.localizedDescription
          }
          self.clear()
        } else {
          switch result {
          case .success(let (snapshot, cues)):
            self.endEditing()
            self.snapshot = snapshot
            self.history = cues
            self.query = ""
            self.copied = nil
            self.error = ""
            self.confirmation = tr("Копия сохранена", "Copy saved") + " · " + (snapshot.revision ?? "DickTator")
          case .failure(let error): self.error = error.localizedDescription
          }
        }
        self.stateChanged()
      }
    }
  }

  private func search() {
    resetLocation()
    searchTask?.cancel()
    searchTask = nil
    let term = query.trimmingCharacters(in: .whitespacesAndNewlines)
    guard expanded, !term.isEmpty, let session else {
      matches = nil
      return
    }
    searchTask = Task { [weak self] in
      do {
        try await Task.sleep(for: .milliseconds(120))
        let found = try await Task.detached(priority: .userInitiated) {
          try session.cueIndices(matching: term)
        }.value
        guard !Task.isCancelled, self?.session === session else { return }
        self?.searchTask = nil
        self?.matches = found
      } catch {
        guard !Task.isCancelled else { return }
        self?.searchTask = nil
        self?.error = tr("Не удалось найти фразы в расшифровке.", "Couldn’t search the transcript.")
      }
    }
  }

  private func clearWaveform() {
    waveformTask?.cancel()
    waveformTask = nil
    waveform = []
  }

  private func loadWaveform() {
    guard reviewable, let session else { return }
    waveformTask = Task { [weak self, weak session] in
      // Imports and new recordings already have levels. A reopened project
      // reads its WAV parts off the main thread, without delaying playback.
      while !Task.isCancelled, session != nil, self?.session === session {
        if let rows = session?.waveform() {
          self?.waveform = rows
          return
        }
        try? await Task.sleep(for: .milliseconds(150))
      }
    }
  }

  func pausePlayback() {
    guard let player else { return }
    player.cancel()
    self.player = nil
    playing = false
  }
  func seek(_ ms: Int, play: Bool? = nil) {
    guard reviewable else { return }
    let resume = play ?? playing
    pausePlayback()
    positionMs = min(snapshot.durationMs, max(0, ms))
    playbackError = ""
    guard resume, let session else { return }
    guard mayPlay() else {
      playbackError = tr("Сначала останови запись или диктовку.", "Stop recording or dictating first.")
      return
    }
    if positionMs == snapshot.durationMs { positionMs = 0 }
    let runner = StudioPlayback()
    player = runner
    playing = true
    runner.play(session: session, from: positionMs, track: solo) { [weak self, weak runner] ms in
      guard let self, let runner, self.player === runner else { return }
      self.positionMs = min(ms, self.snapshot.durationMs)
    } done: { [weak self, weak runner] error in
      guard let self, let runner, self.player === runner else { return }
      self.player = nil
      self.playing = false
      if let error { self.playbackError = error }
      else { self.positionMs = 0 }
    }
  }
  func isolate(_ index: Int) {
    guard wav == nil, index == -1 || tracks.indices.contains(index), solo != index else { return }
    resetLocation()
    solo = index
    seek(positionMs)
  }
  func dismissFeedback() {
    if translationWarning != nil && primaryFeedback == nil { translationWarning = nil }
    error = ""; playbackError = ""; message = ""; confirmation = ""; wavFolder = nil
  }

  func showWavFolder() {
    if let wavFolder, !NSWorkspace.shared.open(wavFolder) {
      error = tr("Не удалось открыть папку WAV.", "Couldn’t open the WAV folder.")
    }
  }

  func copy(translated: Bool, board: NSPasteboard = .general) {
    guard let content = session?.text(translated: translated), !content.isEmpty else { return }
    board.clearContents()
    guard board.setString(content, forType: .string) else {
      error = tr("Не удалось скопировать текст.", "Couldn’t copy the text.")
      return
    }
    copied = translated
    copyTimer?.invalidate()
    copyTimer = Timer.scheduledTimer(withTimeInterval: 1.7, repeats: false) { [weak self] _ in
      Task { @MainActor in self?.copied = nil }
    }
  }
  private func detectLanguage() {
    guard page == .text && automaticLanguage && !running && !saving,
          let hint = StudioSession.textLanguage(input),
          let detected = Language(rawValue: hint), language != detected else { return }
    language = detected
    if snapshot.done { clear() }
  }

  func swap() {
    guard !running, !saving else { return }
    language = language == .english ? .russian : .english
    if let result = session?.text(translated: true), !result.isEmpty {
      input = result
    } else {
      // Honour an explicit override until the user re-enables detection.
      automaticLanguage = false
    }
    clear()
  }
  func openResult() {
    if let path = snapshot.folder {
      if !NSWorkspace.shared.open(URL(fileURLWithPath: path, isDirectory: true)) {
        error = tr("Не удалось открыть папку.", "Couldn’t open the folder.")
      }
    }
  }
  func exportAudio() {
    if let wav { wav.cancel(); return }
    guard let session, !saving, editing == nil, reviewable else { return }
    let track = solo
    chooseFolder(tr("Сохранить WAV", "Save WAV")) { [weak self] url in
      guard let self, self.session === session, self.solo == track else { return }
      self.exportAudio(to: url)
    }
  }

  func exportAudio(to folder: URL) {
    guard let session, !saving, editing == nil, reviewable else { return }
    let job = StudioAudioExport()
    let track = solo
    dismissFeedback()
    wav = job
    wavProgress = 0
    saving = true
    stateChanged()
    let progress = Task { [weak self] in
      while !Task.isCancelled && self?.wav === job {
        let value = job.progress
        if self?.wavProgress != value { self?.wavProgress = value }
        try? await Task.sleep(nanoseconds: 100_000_000)
      }
    }
    DispatchQueue.global(qos: .userInitiated).async {
      let result = Result { try session.exportAudio(to: folder, track: track, using: job) }
      DispatchQueue.main.async {
        progress.cancel()
        self.wav = nil
        self.wavProgress = nil
        self.saving = false
        if self.suppressResults { self.clear() }
        else {
          switch result {
          case .success(let url):
            self.confirmation = tr("WAV сохранён", "WAV saved") + " · " + url.lastPathComponent
            self.wavFolder = url
          case .failure(let error): self.error = error.localizedDescription
          }
        }
        self.stateChanged()
      }
    }
  }

  func export() {
    guard let session, !running, !saving else { return }
    chooseFolder(tr("Сохранить сюда", "Save Here")) { [weak self] url in
      guard let self, self.session === session, !self.running, !self.saving else { return }
      self.saving = true
      self.stateChanged()
      DispatchQueue.global(qos: .userInitiated).async {
        let result = Result { try session.save(to: url); return try session.snapshot() }
        DispatchQueue.main.async {
          self.saving = false
          if self.suppressResults {
            self.clear()
          } else {
            switch result {
            case .success(let snapshot): self.snapshot = snapshot
            case .failure(let error): self.error = error.localizedDescription
            }
          }
          self.stateChanged()
        }
      }
    }
  }
}
