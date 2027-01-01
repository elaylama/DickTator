import AVFoundation
import AudioFIFO
import AudioToolbox
import Core
import CoreAudio
import Foundation

// These values can travel through the Rust worker and back in a snapshot.
// Keep their wire values stable and localize only the text shown to the user.
enum StudioCaptureIssue: String, LocalizedError {
  case noInput = "Микрофон недоступен. Проверь подключение и доступ к микрофону."
  case blocked = "Открой доступ к микрофону в системных настройках или отключи его в списке."
  case denied = "Нет доступа к микрофону. Можно выбрать только звук приложения."
  case noTap = "Нет доступа к звуку. Проверь разрешение на запись системного аудио и перезапусти DickTator."
  case busy = "Источник звука ещё занят. Повтори попытку чуть позже."
  case timeout = "Не удалось вовремя подключить звук. Проверь доступ в настройках macOS."
  case changed = "Источник звука изменился. Обнови список и запусти запись заново."
  case overrun = "Не удалось принять звук вовремя. Проверь частоту и нагрузку на Mac."
  case cancelled = "Запись отменена."

  var message: String {
    switch self {
    case .noInput: return tr(rawValue, "Microphone unavailable. Check the connection and microphone access.")
    case .blocked:
      return tr(rawValue, "Allow microphone access in System Settings or turn off the microphone in the mixer.")
    case .denied: return tr(rawValue, "Microphone access denied. You can still record app audio.")
    case .noTap: return tr(rawValue, "Allow system audio recording in System Settings, then restart DickTator.")
    case .busy: return tr(rawValue, "Audio is still busy. Try again in a moment.")
    case .timeout: return tr(rawValue, "Audio connection timed out. Check audio access in macOS settings.")
    case .changed: return tr(rawValue, "The audio source changed. Refresh the list and restart recording.")
    case .overrun:
      return tr(rawValue, "Audio capture fell behind. Check the sample rate and CPU usage on your Mac.")
    case .cancelled: return tr(rawValue, "Recording canceled.")
    }
  }
  var errorDescription: String? { message }

  static func reason(_ error: Error) -> String {
    (error as? Self)?.rawValue ?? error.localizedDescription
  }
}

// One single-producer FIFO per input. Neither the AVAudioEngine tap nor
// Core Audio's I/O proc allocates, calls the ML engine or waits on the disk.
final class StudioPipe: @unchecked Sendable {
  private let ring: OpaquePointer
  private let signal: DispatchSourceUserDataAdd
  private let queue: DispatchQueue
  private let rate: UInt32
  private let sourceChannels: UInt32
  private var channels: Int { Int(min(2, sourceChannels)) }
  private let ticksPerFrame: Double
  private let maxAge = AVAudioTime.hostTime(forSeconds: 30)
  private let timingSlack = AVAudioTime.hostTime(forSeconds: 0.020)
  private let index: Int
  private var session: StudioSession?
  private var samples = [Float](repeating: 0, count: 8192 * 2)
  var received: UInt32 { fifo_count(ring) }
  // Written only by the consumer. The group reads it after finish() joins
  // this queue, including when Stop raced the pending delivery signal.
  private var expiredPacket = false
  private var lastIdle: UInt64 = 0
  private let idleInterval = AVAudioTime.hostTime(forSeconds: 0.1)
  fileprivate var overrun: Bool { expiredPacket || fifo_failed(ring) }

  init(index: Int, rate: Double, channels: UInt32, target: DispatchQueue? = nil) throws {
    guard rate.isFinite, (8000...192000).contains(rate), let ring = fifo_create(channels)
    else {
      throw StudioError(tr("Выбери источник звука с частотой от 8 до 192 кГц.",
                           "Choose an audio source with a sample rate between 8 and 192 kHz."))
    }
    self.ring = ring
    fifo_enable(ring, false)
    self.index = index
    self.rate = UInt32(rate.rounded())
    sourceChannels = channels
    ticksPerFrame = Double(AVAudioTime.hostTime(forSeconds: 1)) / rate
    queue = DispatchQueue(label: "DickTator.studio.pcm", qos: .userInitiated, target: target)
    signal = DispatchSource.makeUserDataAddSource(queue: queue)
    signal.setEventHandler { [weak self] in self?.drain() }
    signal.activate()
  }
  deinit {
    signal.cancel()
    fifo_destroy(ring)
  }
  func attach(_ session: StudioSession) {
    queue.sync {
      // A registered pipe may already have been sealed when attach returns.
      // Enabling it belongs to the same critical section as the stop boundary.
      if let link = session.inputLink, !link.connect(self) { return }
      self.session = session
      guard session.feed(index, rate: rate, channels: channels, pcm: samples, count: 0) else {
        fifo_cancel(ring)
        return
      }
      if session.inputLink == nil { enable() }
    }
  }
  fileprivate func enable() { fifo_enable(ring, true) }
  fileprivate func seal() {
    fifo_enable(ring, false)
    signal.cancel()
  }

  enum DevicePacket {
    case microphone(UInt32)
    case tap(UnsafePointer<AudioBufferList>)
  }

  // Only device callbacks have a real arrival time. Estimate a missing
  // first-frame timestamp here, before any FIFO delay across pause/resume.
  // Synthetic push/pushTap callers can still send untimed offline PCM.
  func firstHostTime(_ supplied: UInt64, packet: DevicePacket,
                     now: UInt64 = mach_absolute_time()) -> UInt64 {
    let frames: UInt32
    switch packet {
    case .microphone(let count):
      frames = count
    case .tap(let audio):
      // Empty callbacks can confirm silence only with a real device time.
      let idle = supplied <= now ? supplied : 0
      guard audio.pointee.mNumberBuffers > 0 else { return idle }
      let first = audio.pointee.mBuffers
      guard first.mData != nil, first.mDataByteSize > 0 else { return idle }
      let count = first.mNumberChannels
      // As in fifo_push_tap, planar buffers contain one channel each.
      guard count > 0, count <= sourceChannels else { return 0 }
      let stride = count * UInt32(MemoryLayout<Float>.size)
      guard first.mDataByteSize % stride == 0 else { return 0 }
      frames = first.mDataByteSize / stride
    }
    guard frames > 0, frames <= 8192 else { return 0 }
    let span = UInt64((Double(frames) * ticksPerFrame).rounded())
    if supplied > 0, supplied <= now {
      let age = now - supplied
      // Keep an expired timestamp intact so drain() can reject its PCM.
      if age >= span - min(span, timingSlack) { return supplied }
    }
    return now > span ? now - span : 0
  }

  func push(_ audio: UnsafePointer<AudioBufferList>, frames: UInt32, hostTime: UInt64 = 0,
            estimated: Bool = false) {
    fifo_push_at(ring, audio, frames, hostTime, estimated)
    signal.add(data: 1)
  }
  func pushTap(_ audio: UnsafePointer<AudioBufferList>, hostTime: UInt64 = 0,
               estimated: Bool = false) {
    fifo_push_tap(ring, audio, hostTime, estimated)
    signal.add(data: 1)
  }
  func finish() {
    seal()
    queue.sync {
      drain(finishing: true)
      session = nil
    }
  }
  // An app may stop issuing callbacks entirely. No valid future packet can
  // reach back beyond the accepted timestamp history. Keep the WAV headers
  // moving during long silences without guessing about another input's FIFO.
  fileprivate func advanceExpiredSilence() {
    let now = mach_absolute_time()
    guard now > maxAge else { return }
    queue.async { [weak self] in
      guard let self else { return }
      drain()
      confirmIdle(through: now - maxAge)
    }
  }

  private func confirmIdle(through: UInt64) {
    guard let session, !overrun, !fifo_cancelled(ring),
          through > lastIdle, through - lastIdle >= idleInterval else { return }
    let now = mach_absolute_time()
    guard through <= now else { return }
    let age = AVAudioTime.seconds(forHostTime: now - through + timingSlack)
    session.confirmIdle(index, age: UInt64(age * 1_000_000_000))
    lastIdle = through
  }

  private func drain(finishing: Bool = false) {
    guard let session, !fifo_cancelled(ring) else { return }
    // Snapshot before reading. All PCM preceding this tap timestamp must
    // reach the writer before we confirm any silence.
    let idle = fifo_idle_time(ring)
    while true {
      // A rejected write leaves every earlier packet readable. Seal the
      // whole group first, then let finish() drain each input exactly once.
      let failed = overrun
      if failed, !finishing, let link = session.inputLink {
        link.overrun()
        return
      }
      var first: UInt64 = 0
      var estimated = false
      let frames = Int(fifo_read_pcm(ring, &samples, 8192, &first, &estimated))
      if frames == 0 {
        if failed {
          fifo_cancel(ring)
          if session.inputLink == nil { session.fail(StudioCaptureIssue.overrun.rawValue) }
        } else if !finishing && idle > lastIdle {
          confirmIdle(through: idle)
        }
        return
      }
      let now = mach_absolute_time()
      let ticks = first > 0 && now > first ? now - first : 0
      // Expired device audio may belong to a paused or muted interval.
      // Never relabel it as untimed PCM. Drain other accepted packets.
      if ticks > maxAge {
        if !expiredPacket {
          expiredPacket = true
          seal()
        }
        continue
      }
      let age = ticks > 0 ? UInt64(AVAudioTime.seconds(forHostTime: ticks) * 1_000_000_000) : 0
      guard session.feed(index, rate: rate, channels: channels, pcm: samples,
                         count: frames * channels, age: age, estimated: estimated)
      else {
        fifo_cancel(ring)
        return
      }
    }
  }
}

protocol StudioInput: AnyObject {
  // All fallible driver work happens with the FIFO closed. Only attach()
  // can publish samples, once every device in the group is ready.
  func prepare() throws
  func activate() throws
  func attach(_ session: StudioSession)
  func check() throws
  func stop()
}

private final class StudioMicrophone: StudioInput {
  private let device = AVAudioEngine()
  private let pipe: StudioPipe
  private let selectedID: AudioDeviceID?
  private var installed = false
  private var observer: NSObjectProtocol?
  private var last: UInt32 = 0

  init(_ uid: String, index: Int) throws {
    guard AVCaptureDevice.authorizationStatus(for: .audio) == .authorized else { throw StudioCaptureIssue.noInput }
    let input = device.inputNode
    if !uid.isEmpty {
      guard let mic = Microphone.available().first(where: { $0.uid == uid }),
        let unit = input.audioUnit
      else { throw StudioCaptureIssue.noInput }
      var selected = mic.id
      guard AudioUnitSetProperty(
        unit, kAudioOutputUnitProperty_CurrentDevice, kAudioUnitScope_Global, 0, &selected,
        UInt32(MemoryLayout.size(ofValue: selected))) == noErr
      else { throw StudioCaptureIssue.noInput }
      selectedID = selected
    } else { selectedID = nil }
    let format = input.outputFormat(forBus: 0)
    guard format.commonFormat == .pcmFormatFloat32, format.channelCount > 0 else {
      throw StudioCaptureIssue.noInput
    }
    pipe = try StudioPipe(index: index, rate: format.sampleRate, channels: format.channelCount)
  }

  func prepare() {
    device.inputNode.installTap(onBus: 0, bufferSize: 1024, format: nil) { [pipe] buffer, time in
      let frames = buffer.frameLength
      let stamp = time.isHostTimeValid ? time.hostTime : 0
      let first = pipe.firstHostTime(stamp, packet: .microphone(frames))
      pipe.push(buffer.audioBufferList, frames: frames, hostTime: first,
                estimated: stamp == 0 || stamp != first)
    }
    installed = true
    device.prepare()
  }
  func activate() throws {
    guard AVCaptureDevice.authorizationStatus(for: .audio) == .authorized else { throw StudioCaptureIssue.noInput }
    do { try device.start() } catch { throw StudioCaptureIssue.noInput }
    guard device.isRunning else { throw StudioCaptureIssue.noInput }
    if let selectedID {
      var actual = AudioDeviceID(0)
      var size = UInt32(MemoryLayout.size(ofValue: actual))
      guard let unit = device.inputNode.audioUnit,
        AudioUnitGetProperty(unit, kAudioOutputUnitProperty_CurrentDevice, kAudioUnitScope_Global,
                             0, &actual, &size) == noErr, actual == selectedID
      else { throw StudioCaptureIssue.changed }
    }
  }
  func attach(_ session: StudioSession) {
    observer = NotificationCenter.default.addObserver(
      forName: .AVAudioEngineConfigurationChange, object: device, queue: nil
    ) { [weak session] _ in
      if let link = session?.inputLink { link.changed() }
      else { session?.fail(StudioCaptureIssue.changed.rawValue) }
    }
    pipe.attach(session)
  }

  func check() throws {
    let count = pipe.received
    guard count != last, device.isRunning,
      AVCaptureDevice.authorizationStatus(for: .audio) == .authorized
    else { throw StudioCaptureIssue.noInput }
    last = count
  }
  func stop() {
    if let observer { NotificationCenter.default.removeObserver(observer) }
    observer = nil
    device.stop()
    if installed { device.inputNode.removeTap(onBus: 0) }
    installed = false
    pipe.finish()
  }
}

@available(macOS 14.2, *)
private final class StudioTap: StudioInput {
  private let process: OutputProcess?
  private var tap: AudioObjectID = 0
  private var device: AudioDeviceID = 0
  private var proc: AudioDeviceIOProcID?
  private var pipe: StudioPipe?
  private var format = AudioStreamBasicDescription()
  private var started = false
  private var lastCount: UInt32 = 0
  private let queue = DispatchQueue(label: "DickTator.studio.tap", qos: .userInteractive)

  init(_ selected: OutputProcess?, index: Int) throws {
    process = selected
    do {
      let desc: CATapDescription
      if let selected {
        guard selected.exists else { throw StudioCaptureIssue.changed }
        desc = CATapDescription(stereoMixdownOfProcesses: [selected.id])
      } else {
        desc = CATapDescription(stereoGlobalTapButExcludeProcesses: [])
      }
      desc.uuid = UUID()
      desc.name = "DickTator \(index + 1)"
      desc.isPrivate = true
      desc.muteBehavior = .unmuted
      if #available(macOS 26.0, *) { desc.isProcessRestoreEnabled = false }
      guard AudioHardwareCreateProcessTap(desc, &tap) == noErr else { throw StudioCaptureIssue.noTap }
      let uid = try tapUID()
      format = try tapFormat()
      guard format.mFormatID == kAudioFormatLinearPCM,
        format.mFormatFlags & kAudioFormatFlagIsFloat != 0,
        format.mBitsPerChannel == 32, format.mBytesPerFrame > 0
      else { throw StudioCaptureIssue.changed }

      let description: [String: Any] = [
        kAudioAggregateDeviceNameKey: desc.name,
        kAudioAggregateDeviceUIDKey: "DickTator.Tap.\(UUID().uuidString)",
        kAudioAggregateDeviceIsPrivateKey: true, kAudioAggregateDeviceIsStackedKey: false,
        kAudioAggregateDeviceTapAutoStartKey: false,
        kAudioAggregateDeviceTapListKey: [
          [kAudioSubTapUIDKey: uid, kAudioSubTapDriftCompensationKey: true]
        ],
      ]
      guard AudioHardwareCreateAggregateDevice(description as CFDictionary, &device) == noErr
      else { throw StudioCaptureIssue.noTap }
      let pipe = try StudioPipe(
        index: index, rate: format.mSampleRate, channels: format.mChannelsPerFrame)
      self.pipe = pipe
      let status = AudioDeviceCreateIOProcIDWithBlock(&proc, device, queue) { _, data, time, _, _ in
        let first = time.pointee
        let stamp = first.mFlags.contains(.hostTimeValid) ? first.mHostTime : 0
        let start = pipe.firstHostTime(stamp, packet: .tap(data))
        pipe.pushTap(data, hostTime: start, estimated: stamp == 0 || stamp != start)
      }
      guard status == noErr, proc != nil else { throw StudioCaptureIssue.noTap }
    } catch {
      stop()
      throw error
    }
  }

  // Bind to the identifier actually assigned by Core Audio. Do not infer
  // the UID of the live tap from the description used to request it.
  private func tapUID() throws -> String {
    var property = AudioObjectPropertyAddress(
      mSelector: kAudioTapPropertyUID, mScope: kAudioObjectPropertyScopeGlobal,
      mElement: kAudioObjectPropertyElementMain)
    var identifier: Unmanaged<CFString>?
    var size = UInt32(MemoryLayout.size(ofValue: identifier))
    guard AudioObjectGetPropertyData(tap, &property, 0, nil, &size, &identifier) == noErr,
      let uid = identifier?.takeRetainedValue() as String?, !uid.isEmpty
    else { throw StudioCaptureIssue.changed }
    return uid
  }

  private func tapFormat() throws -> AudioStreamBasicDescription {
    var result = AudioStreamBasicDescription()
    var property = AudioObjectPropertyAddress(
      mSelector: kAudioTapPropertyFormat, mScope: kAudioObjectPropertyScopeGlobal,
      mElement: kAudioObjectPropertyElementMain)
    var size = UInt32(MemoryLayout.size(ofValue: result))
    guard AudioObjectGetPropertyData(tap, &property, 0, nil, &size, &result) == noErr
    else { throw StudioCaptureIssue.changed }
    return result
  }
  // AudioDeviceStart can wait for the macOS system-audio permission sheet.
  // Leave the FIFO closed until all selected sources have been prepared.
  func prepare() throws {
    guard process?.exists != false, let proc else { throw StudioCaptureIssue.changed }
    guard AudioDeviceStart(device, proc) == noErr else { throw StudioCaptureIssue.noTap }
    started = true
    try check()
  }
  func activate() throws {
    guard started, pipe != nil else { throw StudioCaptureIssue.noTap }
    try check()
  }
  func attach(_ session: StudioSession) { pipe?.attach(session) }
  func check() throws {
    let now = try tapFormat()
    guard process?.exists != false, now.mSampleRate == format.mSampleRate,
      now.mChannelsPerFrame == format.mChannelsPerFrame, now.mFormatFlags == format.mFormatFlags,
      now.mBytesPerFrame == format.mBytesPerFrame
    else { throw StudioCaptureIssue.changed }
    if let pipe, started {
      let count = pipe.received
      if count == lastCount { pipe.advanceExpiredSilence() }
      lastCount = count
    }
  }

  func stop() {
    if let proc {
      if started { AudioDeviceStop(device, proc) }
      AudioDeviceDestroyIOProcID(device, proc)
      self.proc = nil
    }
    if device != 0 { AudioHardwareDestroyAggregateDevice(device); device = 0 }
    if tap != 0 { AudioHardwareDestroyProcessTap(tap); tap = 0 }
    pipe?.finish()
    pipe = nil
  }
}

// A canceled driver call can outlive its job. Reserve only inputs we are
// actually opening, until their stop() returns. Never wait for a driver
// while holding this lock, or queue a recording to start when a slot frees up.
final class StudioDeviceReservations {
  static let shared = StudioDeviceReservations()

  private let lock = NSLock()
  private var held: [ObjectIdentifier: [StudioSource]] = [:]

  func check(_ sources: [StudioSource]) throws {
    try lock.withLock { try check(sources, excluding: nil) }
  }

  private func check(_ sources: [StudioSource], excluding owner: ObjectIdentifier?) throws {
    var tapGroups = 0
    for (id, group) in held where id != owner {
      if group.contains(where: { !$0.mic }) { tapGroups += 1 }
      for input in group {
        let busy = sources.contains { candidate in
          // The default microphone may be the same device as a named UID.
          if case .microphone(let a) = input, case .microphone(let b) = candidate {
            return a.isEmpty || b.isEmpty || a == b
          }
          return StudioSource.sameSelection(input, candidate)
        }
        if busy { throw StudioCaptureIssue.busy }
      }
    }
    // Permit a different app while one request is stuck. Switching PIDs
    // repeatedly must not stack unbounded calls to the same permission service.
    if tapGroups >= 2 && sources.contains(where: { !$0.mic }) { throw StudioCaptureIssue.busy }
  }

  func reserve(_ source: StudioSource, for capture: AnyObject) throws {
    let id = ObjectIdentifier(capture)
    try lock.withLock {
      try check([source], excluding: id)
      held[id, default: []].append(source)
    }
  }

  // Inputs are always torn down in reverse order on their capture queue.
  func releaseLast(for capture: AnyObject) {
    let id = ObjectIdentifier(capture)
    lock.withLock {
      held[id]?.removeLast()
      if held[id]?.isEmpty == true { held[id] = nil }
    }
  }
}

// Each capture creates and tears down its inputs on its own device queue.
final class StudioCapture {
  // A completed StudioSession can outlive its capture. A late device callback
  // must neither reopen a pipe nor replace a successful stop with an error.
  struct InputLink {
    weak var owner: StudioCapture?
    fileprivate func connect(_ pipe: StudioPipe) -> Bool { owner?.connect(pipe) ?? false }
    func changed() { owner?.stop(error: StudioCaptureIssue.changed.rawValue) }
    fileprivate func overrun() { owner?.stop(error: StudioCaptureIssue.overrun.rawValue) }
  }

  private static let devices = StudioDeviceReservations.shared
  static func checkAvailable(_ sources: [StudioSource]) throws { try devices.check(sources) }

  typealias MakeInput = (StudioSource, Int) throws -> StudioInput
  private let makeInput: MakeInput
  private let queue = DispatchQueue(label: "DickTator.studio.devices", qos: .userInitiated)
  private let finalization = DispatchQueue(label: "DickTator.studio.finish", qos: .userInitiated)
  private var inputs: [StudioInput] = []
  private var monitor: DispatchSourceTimer?
  // The lock protects startup, Stop and the clock cutoff. Never call drivers,
  // deliver PCM or wait on another queue while holding it.
  private let cancelled = NSLock()
  private var session: StudioSession?
  private var startReply: (() -> Void)?
  private var pipes: [StudioPipe] = []
  private var stopping = false
  private var preparing = true

  init(makeInput: @escaping MakeInput = StudioCapture.device) {
    self.makeInput = makeInput
  }

  static func device(_ source: StudioSource, index: Int) throws -> StudioInput {
    switch source {
    case .microphone(let uid): return try StudioMicrophone(uid, index: index)
    case .application(let process):
      guard #available(macOS 14.2, *) else { throw StudioCaptureIssue.noTap }
      return try StudioTap(process, index: index)
    case .system:
      guard #available(macOS 14.2, *) else { throw StudioCaptureIssue.noTap }
      return try StudioTap(nil, index: index)
    }
  }

  // Cancellation and opening the session are mutually exclusive. A pending
  // system dialog need not finish before the window can return to idle.
  func cancelPreparation() -> Bool {
    cancelled.withLock {
      guard preparing else { return false }
      stopping = true
      return true
    }
  }

  // Check the monotonic deadline here as well as in the UI. A delayed main
  // queue must never let a timed-out driver response open a session.
  private func checkPreparation(_ deadline: DispatchTime?, commit: Bool = false) throws {
    try cancelled.withLock {
      if stopping { throw StudioCaptureIssue.cancelled }
      if let deadline, DispatchTime.now() >= deadline { throw StudioCaptureIssue.timeout }
      if commit { preparing = false }
    }
  }

  private func open(_ source: StudioSource, index: Int, group: [StudioSource],
                    deadline: DispatchTime?) throws -> StudioInput {
    try checkPreparation(deadline)
    try Self.devices.reserve(source, for: self)
    do {
      if inputs.isEmpty { try StudioSource.validate(group) }
      try checkPreparation(deadline)
      return try makeInput(source, index)
    } catch {
      Self.devices.releaseLast(for: self)
      throw error
    }
  }

  private func connect(_ pipe: StudioPipe) -> Bool {
    cancelled.withLock {
      guard !stopping else { return false }
      pipes.append(pipe)
      pipe.enable()
      return true
    }
  }

  // Called under cancelled. Either the last attach or a concurrent Stop
  // returns the session to the UI, so a late attachment cannot strand a job.
  private func takeStartReply() -> (() -> Void)? {
    defer { startReply = nil }
    return startReply
  }

  func start(
    config: StudioConfig, sources: [StudioSource], resources: URL, deadline: DispatchTime? = nil,
    completion: @escaping (Result<StudioSession, Error>) -> Void
  ) {
    queue.async { [self] in
      do {
        // Start taps before opening a microphone or creating any files.
        // Preserve the original indices for the mixer, WAVs and languages.
        for microphone in [false, true] {
          for (i, item) in sources.enumerated() where item.mic == microphone {
            let input = try open(item, index: i, group: sources, deadline: deadline)
            inputs.append(input)
            try checkPreparation(deadline)
            try input.prepare()
          }
        }
        // Start the microphone after consent, then recheck the earlier taps.
        // A slow device must not create a project or leak another input's
        // samples into a recording the user can still cancel.
        for input in inputs.reversed() {
          try checkPreparation(deadline)
          try input.activate()
        }
        try checkPreparation(deadline, commit: true)
        let session = try StudioSession(config, resources: resources, capture: inputs.isEmpty ? nil : self)
        let active = cancelled.withLock {
          guard !stopping else { return false }
          self.session = session
          startReply = { completion(.success(session)) }
          return true
        }
        guard active else {
          session.stop()
          DispatchQueue.main.async { completion(.success(session)) }
          return
        }
        if !inputs.isEmpty {
          for input in inputs {
            if cancelled.withLock({ stopping }) { return }
            input.attach(session)
          }
          if cancelled.withLock({ stopping }) { return }
          let timer = DispatchSource.makeTimerSource(queue: queue)
          timer.schedule(deadline: .now() + 2, repeating: 1)
          timer.setEventHandler { [weak self] in
            guard let self else { return }
            do {
              for input in self.inputs {
                if self.cancelled.withLock({ self.stopping }) { return }
                try input.check()
              }
            }
            catch { self.stop(error: StudioCaptureIssue.reason(error)) }
          }
          monitor = timer
          timer.activate()
        }
        if let reply = cancelled.withLock({ takeStartReply() }) {
          DispatchQueue.main.async { reply() }
        }
      } catch {
        DispatchQueue.main.async { completion(.failure(error)) }
        releaseInputs()
      }
    }
  }

  // Seal every producer before returning to the user. A hung check() or
  // device.stop() must never delay draining accepted audio and ending Rust
  // input. Repeated completions queue behind that same drain, not the driver.
  func stop(error: String? = nil, completion: (() -> Void)? = nil) {
    let release = cancelled.withLock {
      let first = !stopping
      stopping = true
      if let session {
        self.session = nil
        let reply = takeStartReply()
        let pending = pipes
        pipes.removeAll()
        for pipe in pending { pipe.seal() }
        // A slow consumer must not add its drain time to any track.
        session.freezeInputClock()
        finalization.async {
          for pipe in pending { pipe.finish() }
          // Stop may have sealed a full FIFO before its signal was delivered.
          if let error { session.fail(error) }
          else if pending.contains(where: \.overrun) { session.fail(StudioCaptureIssue.overrun.rawValue) }
          else { session.stop() }
          if let reply { DispatchQueue.main.async { reply() } }
        }
      }
      if let completion { finalization.async { DispatchQueue.main.async { completion() } } }
      return first
    }
    if release { queue.async { [self] in releaseInputs() } }
  }

  private func releaseInputs() {
    monitor?.cancel()
    monitor = nil
    for input in inputs.reversed() {
      input.stop()
      Self.devices.releaseLast(for: self)
    }
    inputs.removeAll()
  }
}
