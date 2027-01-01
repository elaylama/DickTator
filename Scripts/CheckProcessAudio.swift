import AVFoundation
import Foundation

// Opt-in only. Two short-lived helper processes play distinct quiet tones.
// Only the explicit --check-process-audio-with-mic flag opens a microphone.
// No command here opens a system-wide tap or changes the output volume.
enum ProcessAudioCheck {
  private static let frequencies = [520, 1380]
  private static let rate = 48_000
  private static let missing = StudioError("Не удалось проверить изоляцию звука двух процессов.")

  private final class MeasuredTap: StudioInput {
    let device: StudioInput
    let number: Int
    init(source: StudioSource, index: Int) throws {
      number = index + 1
      print("Track \(number) · preparing input")
      fflush(stdout)
      device = try StudioCapture.device(source, index: index)
    }
    func prepare() throws {
      print("Track \(number) · waiting for audio access")
      fflush(stdout)
      try device.prepare()
    }
    func activate() throws {
      try device.activate()
      print("Track \(number) · ready")
      fflush(stdout)
    }
    func attach(_ session: StudioSession) { device.attach(session) }
    func check() throws { try device.check() }
    func stop() { device.stop() }
  }

  private static func samples(_ frequency: Int) -> [Float] {
    (0..<rate).map { Float(0.012 * sin(2 * .pi * Double(frequency * $0) / Double(rate))) }
  }

  // Analyze 100 ms windows separately so phase changes or silence at the
  // start of capture don't hide a tone. Both frequencies have integer cycles.
  private static func peak(_ pcm: [Float], rate: Double, hz: Int) -> Double {
    let size = Int((rate / 10).rounded())
    guard size > 0, pcm.count >= size else { return 0 }
    let omega = 2 * Double.pi * Double(hz) / rate
    var result = 0.0
    // Include the final samples if a player quits between windows.
    // Keep the same length and frequency resolution at both ends.
    for offset in stride(from: 0, to: pcm.count, by: size) {
      let start = min(offset, pcm.count - size)
      var real = 0.0, imag = 0.0
      for i in 0..<size {
        let value = Double(pcm[start + i])
        real += value * cos(omega * Double(i))
        imag += value * sin(omega * Double(i))
      }
      result = max(result, 2 * hypot(real, imag) / Double(size))
    }
    return result
  }

  static func checkAnalysis() {
    let a = samples(frequencies[0])
    let b = samples(frequencies[1])
    let mix = zip(a, b).map { $0 + $1 }
    for i in 0...1 {
      let f = frequencies[i]
      precondition(abs(peak(i == 0 ? a : b, rate: Double(rate), hz: f) - 0.012) < 0.00001)
      precondition(peak(i == 0 ? b : a, rate: Double(rate), hz: f) < 0.00001)
      precondition(abs(peak(mix, rate: Double(rate), hz: f) - 0.012) < 0.00001)
    }
    // Only the last 50 ms contain the other player. No regular 100 ms
    // window reaches this fragment without the extra end-aligned pass.
    let tail = a + b.prefix(rate / 20)
    precondition(abs(peak(Array(tail), rate: Double(rate), hz: frequencies[1]) - 0.006) < 0.00001)
    print("Offline process signal analysis OK · 520 Hz and 1380 Hz + trailing 50 ms")
  }

  static func playTone() throws {
    let args = CommandLine.arguments
    guard args.count == 4, let hz = Int(args[2]), frequencies.contains(hz),
      let parent = pid_t(args[3]), parent == getppid()
    else { throw missing }
    let engine = AVAudioEngine()
    let player = AVAudioPlayerNode()
    let format = AVAudioFormat(standardFormatWithSampleRate: Double(rate), channels: 2)!
    let buffer = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: UInt32(rate))!
    buffer.frameLength = buffer.frameCapacity
    let tone = samples(hz)
    for i in 0...1 { buffer.floatChannelData![i].update(from: tone, count: tone.count) }
    engine.attach(player)
    engine.connect(player, to: engine.mainMixerNode, format: format)
    try engine.start()
    defer { player.stop(); engine.stop() }
    player.scheduleBuffer(buffer, at: nil, options: .loops)
    player.play()
    let limit = Date().addingTimeInterval(35)
    while Date() < limit && getppid() == parent { Thread.sleep(forTimeInterval: 0.1) }
  }

  private static func wait(_ timeout: Double, until ready: () throws -> Bool) throws {
    let deadline = Date().addingTimeInterval(timeout)
    while try !ready() {
      guard Date() < deadline else { throw missing }
      RunLoop.current.run(until: Date().addingTimeInterval(0.04))
    }
  }

  // Inject the driver boundary only. This test never opens a device, creates
  // a tap or plays a sound. The real FIFO, device monitor, mixer, ASR worker,
  // WAV writer and project exporter remain in the loop.
  private final class SignalInput: StudioInput {
    private let pipe: StudioPipe
    private let queue = DispatchQueue(label: "DickTator.check.signal")
    private let input: AVAudioPCMBuffer
    private let microphone: Bool
    private var timer: DispatchSourceTimer?
    private var disconnected = false

    init(_ index: Int, rate: Int, hz: Int) throws {
      microphone = index == 0
      let channels: UInt32 = index == 0 ? 1 : 2
      pipe = try StudioPipe(index: index, rate: Double(rate), channels: channels)
      let format = AVAudioFormat(commonFormat: .pcmFormatFloat32, sampleRate: Double(rate),
                                 channels: channels, interleaved: false)!
      // All three markers contain an integer number of cycles per 50 ms.
      let frames = rate / 20
      input = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: UInt32(frames))!
      input.frameLength = UInt32(frames)
      for c in 0..<Int(channels) {
        for i in 0..<frames {
          input.floatChannelData![c][i] =
            Float(0.012 * sin(2 * .pi * Double(hz * i) / Double(rate)))
        }
      }
    }
    func prepare() {}
    func activate() {}
    func attach(_ session: StudioSession) {
      pipe.attach(session)
      let timer = DispatchSource.makeTimerSource(queue: queue)
      timer.schedule(deadline: .now() + 0.05, repeating: .milliseconds(50))
      timer.setEventHandler { [weak self] in
        guard let self, !self.disconnected else { return }
        let first = mach_absolute_time() - AVAudioTime.hostTime(forSeconds: 0.05)
        if self.microphone {
          self.pipe.push(self.input.audioBufferList, frames: self.input.frameLength, hostTime: first)
        } else {
          self.pipe.pushTap(self.input.audioBufferList, hostTime: first)
        }
      }
      self.timer = timer
      timer.activate()
    }
    func disconnect() { queue.sync { disconnected = true } }
    func check() throws {
      if queue.sync(execute: { disconnected }) { throw StudioError("Тестовый источник закрыт.") }
    }
    func stop() {
      timer?.cancel()
      queue.sync { pipe.finish() }
    }
  }

  static func offline(_ root: URL) throws {
    let tones = [860] + frequencies
    let inputs = try [16000, 48000, 44100].enumerated().map {
      try SignalInput($0.offset, rate: $0.element, hz: tones[$0.offset])
    }
    // These names are test identifiers only. Nothing is passed to a hardware factory.
    let sources = tones.map { StudioSource.microphone("fixture-\($0)") }
    let capture = StudioCapture { _, index in inputs[index] }
    try run(capture, root, sources, tones: tones.map(Optional.some), hardware: false) {
      inputs[2].disconnect()
    }
    print("Offline isolation OK · 3 injected signals, selective mute, pause, device loss and aligned WAVs")
  }

  static func measure(_ root: URL, microphone: Bool) throws {
    print(ProcessInfo.processInfo.operatingSystemVersionString)
    fflush(stdout)
    guard OutputProcess.supported else { throw StudioError("Нужна macOS 14.2 или новее.") }
    if microphone {
      guard !Microphone.available().isEmpty else { throw StudioError("Микрофон не подключён.") }
      if AVCaptureDevice.authorizationStatus(for: .audio) == .notDetermined {
        AVCaptureDevice.requestAccess(for: .audio) { _ in }
        try wait(45) { AVCaptureDevice.authorizationStatus(for: .audio) != .notDetermined }
      }
      guard AVCaptureDevice.authorizationStatus(for: .audio) == .authorized else {
        throw StudioError("Нет разрешения на микрофон.")
      }
      print("Use wired headphones. Keep quiet until the test asks you to speak.")
      fflush(stdout)
    }
    var children: [Process] = []
    defer {
      for child in children where child.isRunning { child.terminate(); child.waitUntilExit() }
    }
    for hz in frequencies {
      let child = Process()
      child.executableURL = URL(fileURLWithPath: CommandLine.arguments[0])
      child.arguments = ["--play-test-tone", String(hz), String(getpid())]
      try child.run()
      children.append(child)
    }
    var selected: [StudioSource] = []
    try wait(5) {
      guard children.allSatisfy(\.isRunning) else { throw missing }
      let apps = OutputProcess.available()
      selected = children.compactMap { child in
        apps.first(where: { $0.pid == child.processIdentifier }).map(StudioSource.application)
      }
      return selected.count == 2
    }
    print("Selected two playing test processes")
    var tones = frequencies.map(Optional.some)
    if microphone {
      selected.insert(.microphone(""), at: 0)
      tones.insert(nil, at: 0)
    }
    try run(StudioCapture(makeInput: MeasuredTap.init), root, selected, tones: tones, hardware: true) {
      guard children.allSatisfy(\.isRunning) else { throw missing }
      children[1].terminate()
      children[1].waitUntilExit()
    }
    guard children[0].isRunning else { throw missing }
    print("Core Audio isolation OK · two processes, mute, pause, source exit, mic \(microphone)")
  }

  private static func run(
    _ capture: StudioCapture, _ root: URL, _ selected: [StudioSource], tones: [Int?],
    hardware: Bool, disconnect: () throws -> Void
  ) throws {
    let tracks = tones.map { hz in
      StudioTrack(name: hz.map { "\($0) Hz" } ?? "Mic", language: "en")
    }
    let config = StudioConfig(mode: "record", tracks: tracks, translate: false, output: root.path)
    var started: Result<StudioSession, Error>?
    capture.start(config: config, sources: selected, resources: root) { started = $0 }
    defer { capture.stop() }
    do { try wait(20) { started != nil } }
    catch {
      guard capture.cancelPreparation() else { throw error }
      let files = try FileManager.default.contentsOfDirectory(atPath: root.path)
      precondition(!files.contains { $0.hasPrefix("DickTator-") })
      print("Tap preparation pending after 20 s · cancelled without creating a recording")
      throw StudioError("Доступ к звуку не получен за 20 секунд. Проверь разрешение и повтори проверку.")
    }
    let session = try started!.get()
    func elapsed() throws -> Int {
      let snapshot = try session.snapshot()
      if !snapshot.error.isEmpty { throw StudioError(snapshot.error) }
      guard !snapshot.done else { throw missing }
      return snapshot.durationMs
    }
    func advance(_ ms: Int) throws {
      let target = try elapsed() + ms
      try wait(5) { try elapsed() >= target }
    }
    print("Capture running · \(tracks.count) inputs")
    fflush(stdout)
    let muted = tracks.count - 2
    try advance(1200)
    let quietEnd = try elapsed()
    if tones.contains(nil) {
      print("Say a short test phrase now · 3 seconds")
      fflush(stdout)
      try advance(3000)
    }
    guard session.gain(0, track: muted) else { throw missing }
    let from = try elapsed()
    try advance(1100)
    let to = try elapsed()
    guard session.gain(100, track: muted) else { throw missing }
    try advance(600)
    session.pause(true)
    let held = try elapsed()
    let resume = ProcessInfo.processInfo.systemUptime + 0.8
    try wait(3) { ProcessInfo.processInfo.systemUptime >= resume }
    guard try elapsed() == held, try session.snapshot().paused else { throw missing }
    session.pause(false)
    try advance(950)
    let drop = try elapsed()
    try disconnect()
    try wait(5) {
      let state = try session.snapshot()
      return state.finishing || state.done
    }
    try wait(30) { try session.snapshot().done }
    let state = try session.snapshot()
    let expected = hardware ? "Источник звука изменился." : "Тестовый источник закрыт."
    guard state.error.hasPrefix(expected), let folder = state.folder,
      state.durationMs >= drop - 10, state.durationMs <= drop + 2500 else {
      throw StudioError(state.error.isEmpty ? "Захват не остановился при потере источника." : state.error)
    }
    let dir = URL(fileURLWithPath: folder)
    guard FileManager.default.fileExists(atPath: dir.appendingPathComponent("session.dicktator").path)
    else { throw missing }
    let files = try FileManager.default.contentsOfDirectory(atPath: folder)
    guard files.filter({ $0.hasSuffix(".wav") }).count == tracks.count else { throw missing }
    for i in tracks.indices {
      let file = try AVAudioFile(forReading: dir.appendingPathComponent("track-0\(i + 1).wav"))
      let format = file.processingFormat
      let rate = format.sampleRate
      guard rate >= 8000, rate <= 192000, file.length > 0, file.length <= Int64(rate * 20),
        abs(Double(file.length) * 1000 / rate - Double(state.durationMs)) < 3,
        let buffer = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: UInt32(file.length))
      else { throw missing }
      try file.read(into: buffer)
      var microphoneActive = false
      for channel in 0..<Int(format.channelCount) {
        let pcm = Array(UnsafeBufferPointer(start: buffer.floatChannelData![channel],
                                            count: Int(buffer.frameLength)))
        func slice(_ a: Int, _ b: Int) throws -> [Float] {
          let lo = Int(Double(a) * rate / 1000), hi = Int(Double(b) * rate / 1000)
          guard lo >= 0, hi <= pcm.count, hi > lo else { throw missing }
          return Array(pcm[lo..<hi])
        }
        guard let hz = tones[i] else {
          // Speech can itself contain either test frequency. Check bleed
          // only in the initial quiet interval, then require a new signal
          // on at least one channel. Do not print any microphone samples.
          let quiet = try slice(300, quietEnd - 100)
          let speech = try slice(quietEnd, from)
          guard frequencies.allSatisfy({ peak(quiet, rate: rate, hz: $0) < 0.001 }) else {
            throw StudioError("В микрофоне слышен тестовый сигнал. Проверь наушники.")
          }
          let baseline = quiet.map(abs).max() ?? 0
          if (speech.map(abs).max() ?? 0) > max(0.002, 2 * baseline) { microphoneActive = true }
          continue
        }
        let foreign = tones.compactMap { $0 }.filter { $0 != hz }
          .map { peak(pcm, rate: rate, hz: $0) }.max() ?? 0
        let before = peak(try slice(300, from - 100), rate: rate, hz: hz)
        let during = peak(try slice(from + 200, to - 200), rate: rate, hz: hz)
        let after = peak(try slice(held + 200, drop - 100), rate: rate, hz: hz)
        print("Track \(i + 1) · channel \(channel + 1) · \(hz) Hz · \(before), \(during), \(after) · leakage \(foreign)")
        let signal = min(before, after)
        guard signal > 0.0001, signal > foreign * 10,
          i == muted ? during < signal / 20 : during > signal / 2 else { throw missing }
      }
      if tones[i] == nil && !microphoneActive {
        throw StudioError("Не обнаружен сигнал микрофона во время тестовой фразы.")
      }
    }
    print("WAV length \(state.durationMs) ms · pause excluded · source loss stopped the group")
  }
}
