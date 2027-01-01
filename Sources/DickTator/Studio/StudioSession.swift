import CTinyASR
import Core
import Foundation

enum StudioPage: String, CaseIterable {
  case record, live, file, text, dictation

  var streams: Bool { self == .record || self == .live }
  var title: String {
    switch self {
    case .record: return tr("Запись", "Recording")
    case .live: return tr("Субтитры", "Captions")
    case .file: return tr("Файлы", "Files")
    case .text: return tr("Перевод", "Translation")
    case .dictation: return tr("Диктовка", "Dictation")
    }
  }
  var symbol: String {
    switch self {
    case .record: return "waveform"
    case .live: return "captions.bubble"
    case .file: return "doc.badge.arrow.up"
    case .text: return "character.bubble"
    case .dictation: return "mic"
    }
  }
}

struct StudioError: LocalizedError {
  let errorDescription: String?
  init(_ reason: String) { errorDescription = studioMessage(reason) }
}

struct StudioTrack: Codable, Equatable {
  let name: String
  let language: String
}

struct StudioMediaTrack: Decodable, Identifiable, Equatable, Sendable {
  let id: UInt32
  let label: String
  let language: String?

  // Only the media probe generates these labels. Never apply substitutions
  // to a recording's saved track names, device names or app titles.
  var displayLabel: String {
    guard InterfaceLanguage.current == .english, label.hasPrefix("Дорожка ") else { return label }
    return label.components(separatedBy: " · ").map { part in
      if part == "моно" { return "mono" }
      if part == "стерео" { return "stereo" }
      if part.hasPrefix("Дорожка ") { return "Track " + part.dropFirst("Дорожка ".count) }
      if part.hasSuffix(" кан.") { return part.dropLast(" кан.".count) + " ch" }
      if part.hasSuffix(" Гц") { return part.dropLast(" Гц".count) + " Hz" }
      return part
    }.joined(separator: " · ")
  }
}

struct StudioConfig: Encodable {
  let mode: String
  let tracks: [StudioTrack]
  let translate: Bool
  var input: String?
  var output: String?
  var audioTrack: UInt32?
  var initialGain: [UInt16] = []
  var text = ""
  var fallbackLanguage: String?
}

struct StudioSnapshot: Decodable, Equatable {
  struct Restored: Decodable, Equatable {
    let audio: Bool
    let recovery: Bool
    let tracks: [StudioTrack]
  }
  enum TrackIssue: String, Decodable {
    case muted, silent, unrecognized
  }
  struct Meter: Decodable, Equatable {
    var issue: TrackIssue?
    var level = 0
    var active = false
    var captionUntilMs: Int?
    var draft = ""
    var translated = ""
    var language: String?
  }
  struct Cue: Decodable, Equatable {
    let track, start, end: Int
    let original, translated: String
    var language: String?
  }
  var loading = false
  var paused = false
  var finishing = false
  var done = false
  var durationMs = 0
  var progress: Int?
  var meters: [Meter] = []
  var recent: [Cue] = []
  var count = 0
  var folder: String?
  var revision: String?
  var hasTranslation = false
  var translationIssue: String?
  var restored: Restored?
  var error = ""

  func completionNotice(for tracks: [StudioTrack], streams: Bool) -> String? {
    if count == 0 {
      if streams && !meters.isEmpty && meters.allSatisfy({ $0.issue == .muted }) {
        return tr("Все дорожки заглушены.", "All tracks were muted.")
      }
      if streams && !meters.contains(where: \.active) {
        return tr("Нет звука. Проверь источник и разрешения.", "No audio. Check the source and permissions.")
      }
      return tr("Речь не распознана. Проверь язык и уровень звука.",
                "No speech recognized. Check the language and input level.")
    }
    guard streams else { return nil }
    let labels: [(TrackIssue, String)] = [
      (.unrecognized, tr("Речь не распознана", "No speech recognized")),
      (.silent, tr("Без звука", "No audio"))
    ]
    let parts = labels.compactMap { issue, label -> String? in
      let names = zip(tracks, meters).filter { $0.1.issue == issue }.map { $0.0.name }
      return names.isEmpty ? nil : label + " · " + names.joined(separator: ", ")
    }
    return parts.isEmpty ? nil : parts.joined(separator: "  /  ")
  }

  static func timestamp(_ ms: Int) -> String {
    String(format: "%02d:%02d:%02d", ms / 3_600_000, ms / 60000 % 60, ms / 1000 % 60)
  }
}

struct StudioCorrection: Codable, Equatable, Sendable {
  let index: Int
  var original: String
  var translated: String
  // A missing override retains the detector's original decision. Fixed tracks
  // and corrections saved by earlier versions never send a language.
  var language: String? = nil

  func changed(from cue: StudioSnapshot.Cue) -> Bool {
    original != cue.original || translated != cue.translated ||
      (language != nil && language != cue.language)
  }
}

// A handle owns the Rust worker. Strong references in the capture queues keep
// it alive until their last buffer. No callbacks from Rust into Swift.
final class StudioSession: @unchecked Sendable {
  private let handle: OpaquePointer
  // Only live capture has an input gate. File jobs and direct PCM imports
  // keep their existing session lifetime.
  let inputLink: StudioCapture.InputLink?

  fileprivate static func take(_ pointer: UnsafeMutablePointer<CChar>?) -> String {
    guard let pointer else { return "" }
    defer { studio_string_free(pointer) }
    return String(cString: pointer)
  }

  // Rust returns an owned, NUL-terminated UTF-8 allocation. Avoid a second
  // full transcript in memory. Data owns the allocation even if decoding
  // throws, and must return it through Rust's allocator.
  private static func jsonData(_ pointer: UnsafeMutablePointer<CChar>?) -> Data {
    guard let pointer else { return Data() }
    return Data(bytesNoCopy: pointer, count: strlen(pointer), deallocator: .custom { bytes, _ in
      studio_string_free(bytes.assumingMemoryBound(to: CChar.self))
    })
  }

  init(_ config: StudioConfig, resources: URL, capture: StudioCapture? = nil) throws {
    inputLink = capture.map { StudioCapture.InputLink(owner: $0) }
    let encoder = JSONEncoder()
    encoder.keyEncodingStrategy = .convertToSnakeCase
    let json = String(decoding: try encoder.encode(config), as: UTF8.self)
    var error: UnsafeMutablePointer<CChar>?
    guard let session = studio_start(json, resources.path, &error) else {
      throw StudioError(Self.take(error))
    }
    handle = session
  }
  deinit { studio_free(handle) }

  static func textLanguage(_ text: String) -> String? {
    let prefix = String(decoding: text.utf8.prefix(4096), as: UTF8.self)
    switch studio_text_language(prefix) {
    case 1: return "ru"
    case 2: return "en"
    default: return nil
    }
  }

  static func tracks(in url: URL) throws -> [StudioMediaTrack] {
    var error: UnsafeMutablePointer<CChar>?
    guard let data = studio_audio_tracks(url.path, &error) else { throw StudioError(take(error)) }
    return try JSONDecoder().decode([StudioMediaTrack].self, from: Data(take(data).utf8))
  }

  func feed(_ index: Int, rate: UInt32, channels: Int, pcm: UnsafePointer<Float>, count: Int,
            age: UInt64 = 0, estimated: Bool = false) -> Bool {
    studio_feed(handle, index, rate, channels, pcm, count, age, estimated)
  }

  func confirmIdle(_ index: Int, age: UInt64) {
    studio_confirm_idle(handle, index, age)
  }

  func snapshot() throws -> StudioSnapshot {
    let decoder = JSONDecoder()
    decoder.keyDecodingStrategy = .convertFromSnakeCase
    return try decoder.decode(StudioSnapshot.self, from: Self.jsonData(studio_snapshot(handle)))
  }

  func waveform() -> [[UInt8]]? {
    guard let data = studio_waveform(handle) else { return nil }
    return (try? JSONDecoder().decode([[UInt8]].self, from: Self.jsonData(data))) ?? []
  }

  func text(translated: Bool) -> String { Self.take(studio_text(handle, translated)) }
  func cues(matching query: String = "") throws -> [StudioSnapshot.Cue] {
    let data = Self.jsonData(studio_cues(handle, query))
    return try JSONDecoder().decode([StudioSnapshot.Cue].self, from: data)
  }

  func cueIndices(matching query: String) throws -> [Int] {
    let data = Self.jsonData(studio_cue_indices(handle, query))
    return try JSONDecoder().decode([Int].self, from: data)
  }

  func nearestRow(at position: Int, solo: Int, matches: [Int]?) -> Int? {
    guard let ms = UInt64(exactly: position), let track = Int32(exactly: solo) else { return nil }
    let row: Int
    if let matches {
      guard !matches.isEmpty else { return nil }
      row = matches.withUnsafeBufferPointer {
        studio_nearest_row(handle, ms, track, $0.baseAddress, $0.count)
      }
    } else {
      row = studio_nearest_row(handle, ms, track, nil, 0)
    }
    return row >= 0 ? row : nil
  }

  func save(to folder: URL) throws {
    if let error = studio_export(handle, folder.path) { throw StudioError(Self.take(error)) }
  }

  func exportAudio(to parent: URL, track: Int, using job: StudioAudioExport) throws -> URL {
    var error: UnsafeMutablePointer<CChar>?
    guard let index = Int32(exactly: track),
          let path = studio_wav_run(job.handle, handle, parent.path, index, &error) else {
      throw StudioError(Self.take(error))
    }
    return URL(fileURLWithPath: Self.take(path), isDirectory: true)
  }

  func revise(_ edits: [StudioCorrection], destination: URL?) throws {
    let json = String(decoding: try JSONEncoder().encode(edits), as: UTF8.self)
    if let error = studio_revise(handle, json, destination?.path) {
      throw StudioError(Self.take(error))
    }
  }

  func suggest(_ edits: [StudioCorrection], models: URL) throws -> StudioSuggestions {
    let json = String(decoding: try JSONEncoder().encode(edits), as: UTF8.self)
    var error: UnsafeMutablePointer<CChar>?
    guard let task = studio_suggest(handle, models.path, json, &error) else {
      throw StudioError(Self.take(error))
    }
    return StudioSuggestions(task)
  }

  func pause(_ paused: Bool) { studio_pause(handle, paused) }
  func gain(_ percent: UInt16, track: Int) -> Bool { studio_set_gain(handle, track, percent) }
  func playback(at ms: Int, track: Int) throws -> StudioPlayer {
    var error: UnsafeMutablePointer<CChar>?
    guard ms >= 0, let index = Int32(exactly: track),
      let reader = studio_player_new(handle, UInt64(ms), index, &error) else {
      let message = Self.take(error)
      throw StudioError(message.isEmpty
        ? tr("Не удалось открыть запись.", "Couldn’t open the recording.") : message)
    }
    return StudioPlayer(reader)
  }
  func freezeInputClock() { studio_freeze_input_clock(handle) }
  func stop() { studio_stop(handle, nil) }
  func fail(_ reason: String) { studio_stop(handle, reason) }
}

// The worker and UI both retain this handle. The Rust flags are atomic.
final class StudioAudioExport: @unchecked Sendable {
  fileprivate let handle = studio_wav_new()
  deinit { studio_wav_free(handle) }
  var progress: Int { Int(studio_wav_progress(handle)) }
  func cancel() { studio_wav_cancel(handle) }
}

// Holds a snapshot of the draft, independent of playback and the saved project.
final class StudioSuggestions {
  struct Status: Decodable {
    struct Entry: Decodable {
      let index: Int
      let translated: String
    }
    let completed: Int
    let total: Int
    let done: Bool
    let error: String
    let suggestions: [Entry]
  }
  private let handle: OpaquePointer
  fileprivate init(_ handle: OpaquePointer) { self.handle = handle }
  deinit { studio_suggestions_free(handle) }
  func poll() throws -> Status {
    let json = StudioSession.take(studio_suggestions_poll(handle))
    return try JSONDecoder().decode(Status.self, from: Data(json.utf8))
  }
}

// One worker owns this reader. Counts *frames* of stereo, unlike feed()
// which receives the total number of interleaved samples.
final class StudioPlayer {
  private let handle: OpaquePointer
  fileprivate init(_ handle: OpaquePointer) { self.handle = handle }
  deinit { studio_player_free(handle) }
  func read(into samples: inout [Float]) throws -> Int {
    let count = samples.count
    let frames = studio_player_read(handle, &samples, count)
    guard frames >= 0 else {
      throw StudioError(tr("Не удалось прочитать запись.", "Couldn’t read the recording."))
    }
    return Int(frames)
  }
}
