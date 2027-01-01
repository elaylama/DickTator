import CoreAudio
import Foundation

struct Microphone: Equatable {
  let uid: String
  let name: String
  let id: AudioDeviceID

  fileprivate static var deviceList: AudioObjectPropertyAddress {
    AudioObjectPropertyAddress(
      mSelector: kAudioHardwarePropertyDevices,
      mScope: kAudioObjectPropertyScopeGlobal, mElement: kAudioObjectPropertyElementMain)
  }
  fileprivate static var defaultInput: AudioObjectPropertyAddress {
    AudioObjectPropertyAddress(
      mSelector: kAudioHardwarePropertyDefaultInputDevice,
      mScope: kAudioObjectPropertyScopeGlobal, mElement: kAudioObjectPropertyElementMain)
  }

  static func available() -> [Microphone] {
    let system = AudioObjectID(kAudioObjectSystemObject)
    var address = deviceList
    let stride = MemoryLayout<AudioDeviceID>.stride
    var size: UInt32 = 0
    guard AudioObjectGetPropertyDataSize(system, &address, 0, nil, &size) == noErr,
          size > 0, Int(size).isMultiple(of: stride) else {
      return []
    }
    var ids = [AudioDeviceID](repeating: 0, count: Int(size) / stride)
    let result = ids.withUnsafeMutableBytes {
      AudioObjectGetPropertyData(system, &address, 0, nil, &size, $0.baseAddress!)
    }
    guard result == noErr else { return [] }
    return ids.prefix(Int(size) / stride).compactMap { id in
      var input = AudioObjectPropertyAddress(
        mSelector: kAudioDevicePropertyStreams,
        mScope: kAudioDevicePropertyScopeInput, mElement: kAudioObjectPropertyElementMain)
      var streamBytes: UInt32 = 0
      guard AudioObjectGetPropertyDataSize(id, &input, 0, nil, &streamBytes) == noErr, streamBytes > 0 else {
        return nil
      }
      func property(_ selector: AudioObjectPropertySelector) -> String? {
        var address = AudioObjectPropertyAddress(
          mSelector: selector,
          mScope: kAudioObjectPropertyScopeGlobal, mElement: kAudioObjectPropertyElementMain)
        var value: Unmanaged<CFString>?
        var length = UInt32(MemoryLayout.size(ofValue: value))
        guard AudioObjectGetPropertyData(id, &address, 0, nil, &length, &value) == noErr else {
          return nil
        }
        return value?.takeRetainedValue() as String?
      }
      guard let name = property(kAudioObjectPropertyName),
        let uid = property(kAudioDevicePropertyDeviceUID), !uid.hasPrefix("DickTator.Tap.")
      else { return nil }
      return Microphone(uid: uid, name: name, id: id)
    }.sorted { $0.name < $1.name }
  }
}

/// Core Audio can synchronously wait for third-party drivers. Subscribe and
/// enumerate on a serial queue, including the first scan at login. This cache
/// is for the UI only. Capture always resolves the selected UID again.
final class MicrophoneMonitor {
  private let queue = DispatchQueue(label: "DickTator.inputs", qos: .utility)
  private let updated: @MainActor ([Microphone]) -> Void
  private let defaultChanged: @MainActor () -> Void
  private var listener: AudioObjectPropertyListenerBlock?
  private var defaultListener: AudioObjectPropertyListenerBlock?
  private var fallback: DispatchSourceTimer?

  init(
    defaultChanged: @escaping @MainActor () -> Void = {},
    updated: @escaping @MainActor ([Microphone]) -> Void
  ) {
    self.updated = updated
    self.defaultChanged = defaultChanged
    queue.async { [weak self] in self?.start() }
  }

  private func start() {
    // Switching the default input does not necessarily change the device list.
    var input = Microphone.defaultInput
    let switched: AudioObjectPropertyListenerBlock = { [weak self] _, _ in
      DispatchQueue.main.async { [weak self] in self?.defaultChanged() }
    }
    if AudioObjectAddPropertyListenerBlock(
      AudioObjectID(kAudioObjectSystemObject), &input, queue, switched
    ) == noErr { defaultListener = switched }
    var property = Microphone.deviceList
    let changed: AudioObjectPropertyListenerBlock = { [weak self] _, _ in self?.refresh() }
    if AudioObjectAddPropertyListenerBlock(
      AudioObjectID(kAudioObjectSystemObject), &property, queue, changed
    ) == noErr {
      listener = changed
    } else {
      // Keep hot-plug working even when the HAL rejects subscriptions.
      let timer = DispatchSource.makeTimerSource(queue: queue)
      timer.schedule(deadline: .now() + 5, repeating: 5, leeway: .seconds(1))
      timer.setEventHandler { [weak self] in self?.refresh() }
      timer.activate()
      fallback = timer
    }
    refresh()
  }

  private func refresh() {
    let devices = Microphone.available()
    DispatchQueue.main.async { [weak self] in self?.updated(devices) }
  }

  deinit {
    fallback?.cancel()
    queue.async { [queue, listener, defaultListener] in
      for (address, callback) in [(Microphone.deviceList, listener), (Microphone.defaultInput, defaultListener)] {
        guard let callback else { continue }
        var property = address
        AudioObjectRemovePropertyListenerBlock(
          AudioObjectID(kAudioObjectSystemObject), &property, queue, callback)
      }
    }
  }
}
