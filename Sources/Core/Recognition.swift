import CTinyASR
import Foundation

public enum RecognitionError: Error {
  case model, session, response
}

public enum Language: String, CaseIterable {
  case automatic = "auto"
  case russian = "ru"
  case english = "en"
  public static let explicit: [Language] = [.russian, .english]

  public var name: String {
    switch self {
    case .automatic: return tr("Авто", "Auto")
    case .russian: return tr("Русский", "Russian")
    case .english: return tr("Английский", "English")
    }
  }
  public var shortName: String { self == .automatic ? name : rawValue.uppercased() }
}

/// Confine the model and all its sessions to the recognition queue.
public final class TinyASREngine {
  fileprivate let model: OpaquePointer
  fileprivate let directory: URL
  public static let threads: UInt32 = 4
  public init(directory: URL, threads: UInt32 = TinyASREngine.threads) throws {
    guard tinyasr_version() == 10 else { throw RecognitionError.model }
    guard let loaded = dictation_model_load(directory.path, threads) else {
      throw RecognitionError.model
    }
    self.directory = directory
    model = loaded
  }
  public func warmUp() throws {
    let session = try makeSession()
    _ = try session.push((0..<16000).map { Float(sin(Double($0) * 0.083) * 0.1) })
    _ = try session.finish()
  }
  public func makeSession(language: Language = .russian, prime: Bool = true) throws
    -> RecognitionSession
  {
    try RecognitionSession(self, language: language, prime: prime)
  }
  deinit { dictation_model_free(model) }
}

public final class RecognitionSession {
  // The Rust decoder borrows its model. Keep it alive through dictation_free.
  private let owner: TinyASREngine
  private var handle: OpaquePointer?
  private var finalLanguage: Language?

  public var detectedLanguage: Language? {
    guard let handle else { return finalLanguage }
    guard let code = dictation_language(handle) else { return nil }
    return Language(rawValue: String(cString: code))
  }

  fileprivate init(_ engine: TinyASREngine, language: Language, prime: Bool) throws {
    owner = engine
    if language == .automatic {
      handle = dictation_new_auto(
        engine.model, engine.directory.path, InterfaceLanguage.current.rawValue, prime)
    } else {
      handle = dictation_new(engine.model, language.rawValue, prime)
    }
    guard handle != nil else { throw RecognitionError.session }
  }

  public func push(_ samples: [Float]) throws -> String? {
    guard let handle else { throw RecognitionError.session }
    var preview: UnsafePointer<CChar>?
    let ok = samples.withUnsafeBufferPointer {
      dictation_push(handle, $0.baseAddress, $0.count, &preview)
    }
    guard ok else { throw RecognitionError.response }
    return preview.map { String(cString: $0) }
  }

  public func finish() throws -> String {
    guard let handle else { throw RecognitionError.session }
    defer {
      dictation_free(handle)
      self.handle = nil
    }
    guard let result = dictation_finish(handle) else { throw RecognitionError.response }
    finalLanguage = detectedLanguage
    return String(cString: result)
  }

  deinit { if let handle { dictation_free(handle) } }
}
