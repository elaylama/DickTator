import AVFoundation
import AudioFIFO
import AudioToolbox
import Core

private final class Stream {
  let ring: OpaquePointer
  let signal: DispatchSourceUserDataAdd
  private let buffer: AVAudioPCMBuffer
  private let resampler: PCMConverter
  private var session: RecognitionSession?
  private var detectsLanguage = false
  private var lastLanguage: Language?
  private let handler: (AudioCaptureService.Event) -> Void

  init(
    format: AVAudioFormat, queue: DispatchQueue,
    handler: @escaping (AudioCaptureService.Event) -> Void
  ) throws {
    resampler = try PCMConverter(format)
    guard format.commonFormat == .pcmFormatFloat32, !format.isInterleaved,
      let buffer = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: 8192),
      let ring = fifo_create(format.channelCount)
    else { throw AudioIssue.format }
    self.buffer = buffer
    self.ring = ring
    self.handler = handler
    signal = DispatchSource.makeUserDataAddSource(queue: queue)
    signal.setEventHandler { [weak self] in self?.drain(final: false) }
    signal.activate()
  }
  deinit {
    signal.cancel()
    fifo_destroy(ring)
  }

  func begin(_ model: TinyASREngine?, _ language: Language) {
    guard !fifo_cancelled(ring) else { return }
    do {
      guard let model else { throw RecognitionError.model }
      session = try model.makeSession(language: language)
      detectsLanguage = language == .automatic
      lastLanguage = nil
    } catch { abort(error) }
  }

  private func abort(_ error: Error) {
    fifo_cancel(ring)
    signal.cancel()
    session = nil
    // TinyLID is loaded on demand. A damaged detector must not look like
    // a microphone failure or prevent retrying with an explicit language.
    handler(error is RecognitionError ? .modelError : .failed)
  }

  // The audio engine can keep its tap alive while the driver is blocked.
  // Discard the decoder on its own queue without waiting for that tap.
  func discard(on queue: DispatchQueue) {
    guard !fifo_cancelled(ring) else { return }
    fifo_cancel(ring)
    signal.cancel()
    queue.async { [self] in session = nil }
  }

  func inputStopped() { handler(.stopped) }

  private func publish(_ text: String?, from session: RecognitionSession) {
    // Language may arrive alone, including in the resampler's final block.
    let language = detectsLanguage ? session.detectedLanguage : nil
    guard text != nil || language != lastLanguage else { return }
    lastLanguage = language
    handler(.draft(text, language: language))
  }

  // Only the serial recognition queue reads the FIFO or touches the C session.
  func drain(final: Bool) {
    guard let session, !fifo_cancelled(ring) else { return }
    do {
      var peak: Float = 0
      var gotAudio = false
      while !fifo_cancelled(ring) {
        guard !fifo_failed(ring) else { throw AudioIssue.overflow }
        buffer.frameLength = buffer.frameCapacity
        let length = fifo_read(ring, buffer.mutableAudioBufferList)
        if length == 0 { break }
        gotAudio = true
        buffer.frameLength = length
        let pcm = try resampler.convert(buffer)
        if !pcm.isEmpty {
          let power = pcm.reduce(Float.zero) { $0 + $1 * $1 } / Float(pcm.count)
          peak = max(peak, sqrtf(power))
          publish(try session.push(pcm), from: session)
        }
      }
      guard !fifo_cancelled(ring), !fifo_failed(ring) else { throw AudioIssue.overflow }
      if final {
        let tail = try resampler.convert(nil)
        if !tail.isEmpty { publish(try session.push(tail), from: session) }
        let text = try session.finish()
        // A short utterance may yield a language only when the decoder flushes.
        let language = session.detectedLanguage ?? lastLanguage
        self.session = nil
        handler(.final(text, language: language))
      } else if gotAudio {
        handler(.volume(min(1, sqrtf(peak * 5))))
      }
    } catch { if !fifo_cancelled(ring) { abort(error) } }
  }
}

final class AudioCaptureService {
  enum Event {
    case started
    case stopped
    case volume(Float)
    case draft(String?, language: Language? = nil)
    case final(String, language: Language? = nil)
    case modelError
    case failed
  }
  private let capture: DispatchQueue
  private let recognition = DispatchQueue(label: "DickTator.asr", qos: .userInitiated)
  // Device discovery and prepare() can block the capture queue. Invalidate
  // a pending start immediately on key-up, without locking any PCM path.
  private let requestLock = NSLock()
  private var requestedID: UUID?
  private var pendingStarts = 0
  private var model: TinyASREngine?  // recognition queue
  private var engine: AVAudioEngine?  // capture queue
  private var reserved = false
  // Written on the capture queue under requestLock. A key release can close
  // the FIFO immediately even when the driver is still inside start() or stop().
  private var stream: Stream?
  private var activeID: UUID?
  private var observer: NSObjectProtocol?
  private var watchdog: DispatchSourceTimer?

  init(captureTarget: DispatchQueue? = nil) {
    capture = DispatchQueue(label: "DickTator.capture", qos: .userInitiated, target: captureTarget)
  }

  private func checkRequest(_ id: UUID) throws {
    guard requestLock.withLock({ requestedID == id }) else { throw CancellationError() }
  }

  func load(completion: @escaping (Bool) -> Void) {
    recognition.async {
      do {
        guard let path = Bundle.main.resourceURL else { throw RecognitionError.model }
        let model = try TinyASREngine(directory: path.appendingPathComponent("Models"))
        // Check that a session can be created without decoding a synthetic
        // utterance at every launch. Real sessions still prime normally.
        _ = try model.makeSession(prime: false)
        self.model = model
        DispatchQueue.main.async { completion(true) }
      } catch { DispatchQueue.main.async { completion(false) } }
    }
  }

  func unload() {
    // Serialized with loading and recognition. A cancelled session retains
    // its own model until its last audio buffer has been released.
    recognition.async { [self] in model = nil }
  }

  func start(_ id: UUID, device: String, language: Language, event: @escaping (Event) -> Void) {
    let deliver: (Event) -> Void = { result in DispatchQueue.main.async { event(result) } }
    // Allow one fast retry behind a canceled start, without accumulating
    // requests if a driver never returns.
    let accepted = requestLock.withLock {
      guard requestedID == nil, pendingStarts < 2 else { return false }
      requestedID = id
      pendingStarts += 1
      return true
    }
    guard accepted else { deliver(.failed); return }
    capture.async { [self] in
      defer {
        requestLock.withLock {
          pendingStarts -= 1
          if requestedID == id && activeID != id { requestedID = nil }
        }
      }
      guard engine == nil else {
        deliver(.failed)
        return
      }
      do {
        try checkRequest(id)
        try StudioDeviceReservations.shared.reserve(.microphone(device), for: self)
        reserved = true
        guard AVCaptureDevice.authorizationStatus(for: .audio) == .authorized else { throw AudioIssue.input }
        let engine = AVAudioEngine()
        let input = engine.inputNode
        if !device.isEmpty {
          guard let info = Microphone.available().first(where: { $0.uid == device }),
            let unit = input.audioUnit
          else { throw AudioIssue.input }
          var selected = info.id
          guard
            AudioUnitSetProperty(
              unit, kAudioOutputUnitProperty_CurrentDevice, kAudioUnitScope_Global,
              0, &selected, UInt32(MemoryLayout.size(ofValue: selected))) == noErr
          else { throw AudioIssue.input }
        }
        let format = input.outputFormat(forBus: 0)
        try checkRequest(id)
        guard format.sampleRate > 0, format.channelCount > 0 else { throw AudioIssue.input }
        let pipe = try Stream(format: format, queue: recognition, handler: deliver)
        self.engine = engine
        requestLock.withLock {
          stream = pipe
          activeID = id
        }
        recognition.async { pipe.begin(self.model, language) }
        input.installTap(onBus: 0, bufferSize: 1024, format: nil) { buffer, _ in
          fifo_push(pipe.ring, buffer.audioBufferList, buffer.frameLength)
          pipe.signal.add(data: 1)
        }
        try checkRequest(id)
        engine.prepare()
        try checkRequest(id)
        try engine.start()
        try checkRequest(id)
        let running = engine.isRunning
        try checkRequest(id)
        guard running else { throw AudioIssue.input }
        observer = NotificationCenter.default.addObserver(
          forName: .AVAudioEngineConfigurationChange,
          object: engine, queue: nil
        ) { [weak self] _ in
          self?.deviceFailed(id, deliver)
        }
        var last: UInt32 = 0
        let timer = DispatchSource.makeTimerSource(queue: capture)
        timer.schedule(deadline: .now() + 1.8, repeating: 1.0)
        timer.setEventHandler { [weak self] in
          guard let self, self.activeID == id, (try? self.checkRequest(id)) != nil else { return }
          let received = fifo_count(pipe.ring)
          if received == last || !engine.isRunning || fifo_failed(pipe.ring)
            || AVCaptureDevice.authorizationStatus(for: .audio) != .authorized
          {
            // Once listening, there is no startup timer. Notify the UI even
            // if a disconnected device subsequently blocks inside stop().
            self.deviceFailed(id, deliver)
          }
          last = received
        }
        watchdog = timer
        timer.resume()
        deliver(.started)
      } catch { retireStart(error, deliver) }
    }
  }

  // A callback can supply real samples before start() returns. Key-up
  // already closed the FIFO, so only the part held by the user remains.
  private func retireStart(_ error: Error, _ deliver: (Event) -> Void) {
    let released = error is CancellationError
    let flush = released && stream.map { !fifo_cancelled($0.ring) && fifo_count($0.ring) > 0 } == true
    teardown(cancel: !flush)
    if !flush { deliver(released ? .final("") : .failed) }
  }

  func stop(_ id: UUID, cancel: Bool) {
    _ = endRequest(id, reason: cancel ? .cancel : .release)
  }

  func deviceFailed(_ id: UUID, _ deliver: (Event) -> Void) {
    if endRequest(id, reason: .deviceFailure) { deliver(.failed) }
  }

  private enum StopReason { case release, cancel, deviceFailure }
  private func endRequest(_ id: UUID, reason: StopReason) -> Bool {
    let cancel = reason != .release
    let stop = requestLock.withLock {
      // A late configuration callback or watchdog cannot revoke a normal
      // key release. Explicit cancellation can still interrupt its flush.
      if reason == .deviceFailure && requestedID != id { return false }
      if activeID == id, let stream {
        fifo_enable(stream.ring, false)
        if cancel { stream.discard(on: recognition) }
      }
      guard requestedID == id else { return false }
      requestedID = nil
      return true
    }
    guard stop else { return false }
    capture.async { [self] in
      guard activeID == id else { return }
      teardown(cancel: cancel)
    }
    return true
  }

  private func teardown(cancel: Bool) {
    watchdog?.cancel()
    watchdog = nil
    if let observer { NotificationCenter.default.removeObserver(observer) }
    observer = nil
    if cancel { stream?.discard(on: recognition) }
    engine?.stop()
    engine?.inputNode.removeTap(onBus: 0)
    engine = nil
    if reserved {
      StudioDeviceReservations.shared.releaseLast(for: self)
      reserved = false
    }
    guard let pipe = stream else { return }
    requestLock.withLock {
      if requestedID == activeID { requestedID = nil }
      activeID = nil
      stream = nil
    }
    pipe.signal.cancel()
    if !cancel { pipe.inputStopped() }
    recognition.async { if !cancel { pipe.drain(final: true) } }
  }
  func shutdown() {
    requestLock.withLock {
      requestedID = nil
      stream?.discard(on: recognition)
    }
    capture.async { [self] in teardown(cancel: true) }
    unload()
  }
}
