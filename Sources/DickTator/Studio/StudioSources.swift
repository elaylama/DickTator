import AppKit
import Core
import CoreAudio
import Foundation

struct OutputProcess: Equatable, Identifiable {
  let id: AudioObjectID
  let pid: pid_t
  let name: String
  var title: String { "\(name) · \(pid)" }
  var key: String { "\(id)-\(pid)" }

  static var supported: Bool {
    if #available(macOS 14.2, *) { return true }
    return false
  }

  static func available() -> [Self] {
    guard #available(macOS 14.2, *) else { return [] }
    let system = AudioObjectID(kAudioObjectSystemObject)
    var property = address(kAudioHardwarePropertyProcessObjectList)
    var size: UInt32 = 0
    let stride = MemoryLayout<AudioObjectID>.stride
    guard AudioObjectGetPropertyDataSize(system, &property, 0, nil, &size) == noErr,
          size > 0, Int(size).isMultiple(of: stride) else { return [] }
    var ids = [AudioObjectID](repeating: 0, count: Int(size) / stride)
    let result = ids.withUnsafeMutableBytes {
      AudioObjectGetPropertyData(system, &property, 0, nil, &size, $0.baseAddress!)
    }
    guard result == noErr else { return [] }
    return ids.prefix(Int(size) / stride).compactMap { id -> Self? in
      let pid = pid_t(bitPattern: value(id, kAudioProcessPropertyPID))
      guard pid > 0, pid != getpid(), value(id, kAudioProcessPropertyIsRunningOutput) != 0
      else { return nil }
      let app = NSRunningApplication(processIdentifier: pid)
      var selector = address(kAudioProcessPropertyBundleID)
      var bundle: Unmanaged<CFString>?
      var bytes = UInt32(MemoryLayout.size(ofValue: bundle))
      let status = AudioObjectGetPropertyData(id, &selector, 0, nil, &bytes, &bundle)
      let fallback = status == noErr ? bundle?.takeRetainedValue() as String? : nil
      let name = app?.localizedName ?? fallback ?? ""
      return Self(id: id, pid: pid, name: name.isEmpty ? tr("Процесс", "Process") : name)
    }.sorted { $0.title.localizedStandardCompare($1.title) == .orderedAscending }
  }

  var exists: Bool {
    guard #available(macOS 14.2, *) else { return false }
    return pid > 0 && value(id, kAudioProcessPropertyPID) == UInt32(pid)
  }
}

private func address(_ selector: AudioObjectPropertySelector) -> AudioObjectPropertyAddress {
  .init(mSelector: selector, mScope: kAudioObjectPropertyScopeGlobal,
        mElement: kAudioObjectPropertyElementMain)
}

private func value(_ id: AudioObjectID, _ selector: AudioObjectPropertySelector) -> UInt32 {
  var property = address(selector)
  var result: UInt32 = 0
  var size = UInt32(MemoryLayout.size(ofValue: result))
  guard AudioObjectGetPropertyData(id, &property, 0, nil, &size, &result) == noErr else { return 0 }
  return result
}

enum StudioSource: Equatable {
  case microphone(String)
  case application(OutputProcess)
  case system

  var mic: Bool {
    if case .microphone = self { return true }
    return false
  }

  // The process can change its display name while a source menu is open.
  static func sameSelection(_ lhs: Self?, _ rhs: Self?) -> Bool {
    if case .application(let a) = lhs, case .application(let b) = rhs {
      return a.id == b.id && a.pid == b.pid
    }
    return lhs == rhs
  }

  static func validateSelection(_ sources: [Self]) throws {
    guard !sources.isEmpty else {
      throw StudioError(tr("Выбери микрофон или звук приложения.",
                           "Choose a microphone or an app’s audio."))
    }
    if sources.contains(.system) && sources.filter({ !$0.mic }).count > 1 {
      throw StudioError(tr("Весь системный звук уже включает приложения. Выбери один вариант.",
                           "System audio already includes all apps. Choose one source."))
    }
    for (i, source) in sources.enumerated() {
      let duplicate = sources.prefix(i).contains { sameSelection(source, $0) }
      guard !duplicate else {
        throw StudioError(tr("Один источник можно добавить только один раз.",
                             "You can only add each source once."))
      }
    }
  }

  // The capture queue checks the actual Core Audio identity before opening
  // any source. A stale selection never falls back to another app or device.
  static func validate(_ sources: [Self]) throws {
    try validateSelection(sources)
    for source in sources {
      if case .application(let process) = source, !process.exists {
        throw StudioError(tr("Источник больше недоступен. Включи в нём звук и обнови список.",
                             "This source is no longer available. Play audio in the app and refresh the list."))
      }
    }
  }
}
