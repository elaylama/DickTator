import AVFoundation
import AudioFIFO
import Foundation

// The default check exercises the Swift / C / Rust boundary and capture FIFO
// without opening any devices. The process audio check requires explicit opt-in.
@main struct StudioCheck {
  static func wait(_ session: StudioSession) throws -> StudioSnapshot {
    let limit = Date().addingTimeInterval(60)
    while Date() < limit {
      let snapshot = try session.snapshot()
      if snapshot.done {
        precondition(snapshot.error.isEmpty, snapshot.error)
        return snapshot
      }
      Thread.sleep(forTimeInterval: 0.025)
    }
    fatalError("Studio worker timed out")
  }

  static func samples(_ language: String) throws -> [Float] {
    if let directory = ProcessInfo.processInfo.environment["DICKTATOR_TEST_SPEECH"] {
      let file = URL(fileURLWithPath: directory).appendingPathComponent(language + ".pcm")
      return try Data(contentsOf: file).withUnsafeBytes { raw in
        stride(from: 0, to: raw.count, by: 2).map { i in
          Float(raw.loadUnaligned(fromByteOffset: i, as: Int16.self)) / 32768
        }
      }
    }
    return [Float](repeating: 0, count: 8000)
  }

  static func feed(_ pipes: [StudioPipe], _ sources: [[Float]]) {
    // A freshly resumed capture must discard any part of a driver packet
    // recorded before resume. Feed both synthetic devices on the same clock,
    // after their actual sampling interval, with first-frame host times.
    let buffers = [1, 2].map { count in
      let format = AVAudioFormat(commonFormat: .pcmFormatFloat32, sampleRate: 16000,
        channels: AVAudioChannelCount(count), interleaved: true)!
      return AVAudioPCMBuffer(pcmFormat: format, frameCapacity: 1024)!
    }
    let total = sources.map(\.count).max() ?? 0
    let start = mach_absolute_time()
    for offset in stride(from: 0, to: total, by: 1024) {
      let frames = min(1024, total - offset)
      let first = start + AVAudioTime.hostTime(forSeconds: Double(offset) / 16000)
      let deadline = start + AVAudioTime.hostTime(forSeconds: Double(offset + frames) / 16000)
      let now = mach_absolute_time()
      if now < deadline {
        Thread.sleep(forTimeInterval: AVAudioTime.seconds(forHostTime: deadline - now))
      }
      for lane in pipes.indices {
        let pcm = sources[lane]
        let buffer = buffers[lane]
        buffer.frameLength = UInt32(frames)
        let raw = buffer.floatChannelData![0]
        for i in 0..<frames {
          let sample = offset + i < pcm.count ? pcm[offset + i] : 0
          if lane == 0 {
            raw[i] = sample
          } else {
            raw[i * 2] = sample
            raw[i * 2 + 1] = sample * 0.75
          }
        }
        if lane == 0 {
          pipes[lane].push(buffer.audioBufferList, frames: UInt32(frames), hostTime: first)
        } else {
          pipes[lane].pushTap(buffer.audioBufferList, hostTime: first)
        }
      }
    }
    for pipe in pipes { pipe.finish() }
  }

  static func checkTapBuffers() {
    for packed in [true, false] {
      let format = AVAudioFormat(commonFormat: .pcmFormatFloat32,
                                 sampleRate: 48000, channels: 2, interleaved: packed)!
      let buffer = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: 64)!
      buffer.frameLength = 64
      let channels = buffer.floatChannelData!
      for frame in 0..<64 {
        channels[0][packed ? frame * 2 : frame] = Float(frame)
        channels[packed ? 0 : 1][packed ? frame * 2 + 1 : frame] = -Float(frame)
      }
      let ring = fifo_create(2)!
      defer { fifo_destroy(ring) }
      fifo_enable(ring, false)
      for _ in 0..<80 {
        fifo_push_tap(ring, buffer.audioBufferList, 1, false)
        fifo_push_at(ring, buffer.audioBufferList, 64, 2, false)
      }
      precondition(fifo_count(ring) == 0 && !fifo_failed(ring))
      fifo_enable(ring, true)
      var samples = [Float](repeating: 0, count: 128)
      fifo_push_tap(ring, buffer.audioBufferList, 17_000_000_001, false)
      var time: UInt64 = 0
      precondition(!fifo_failed(ring) && fifo_read_pcm(ring, &samples, 64, &time, nil) == 64)
      precondition(time == 17_000_000_001)
      precondition(samples == (0..<64).flatMap { [Float($0), -Float($0)] })
    }
  }

  // Read PCM back from disk. The same packet must be attenuated on the first
  // lane and untouched on the second, including while one lane is muted.
  // Exercise the real AVAudioPlayerNode and mixer without ever opening the
  // host's sound output or changing its volume.
  static func checkOfflineRender(_ mix: AVAudioPCMBuffer, _ solo: AVAudioPCMBuffer) throws {
    let engine = AVAudioEngine()
    let format = mix.format
    try engine.enableManualRenderingMode(.offline, format: format, maximumFrameCount: 512)
    let player = AVAudioPlayerNode()
    engine.attach(player)
    engine.connect(player, to: engine.mainMixerNode, format: format)
    engine.prepare()
    try engine.start()
    defer { player.stop(); engine.stop() }
    player.scheduleBuffer(mix)
    player.scheduleBuffer(solo)
    player.play()
    let out = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: 512)!
    let total = Int(mix.frameLength + solo.frameLength)
    var position = 0
    for _ in 0..<100 where position < total {
      let length = min(512, AVAudioFrameCount(total - position))
      let status = try engine.renderOffline(length, to: out)
      if status == .cannotDoInCurrentContext { continue }
      precondition(status == .success && out.frameLength == length)
      for i in 0..<Int(length) {
        let index = position + i
        let first = index < Int(mix.frameLength)
        let source = first ? mix : solo
        let offset = first ? index : index - Int(mix.frameLength)
        for channel in 0..<2 {
          let value = out.floatChannelData![channel][i]
          precondition(abs(value - source.floatChannelData![channel][offset]) < 0.00001)
        }
      }
      position += Int(length)
    }
    precondition(position == total)
    print("AVAudioEngine offline render OK · \(position) stereo frames")
  }

  static func checkEmptyInputs(_ assets: URL) throws {
    let tracks = ["Off", "Quiet", "Signal"].map { StudioTrack(name: $0, language: "auto") }
    let config = StudioConfig(mode: "live", tracks: tracks, translate: false, initialGain: [0, 100, 100])
    let session = try StudioSession(config, resources: assets)
    for (i, level) in [Float(0.3), 0, 0.001].enumerated() {
      let packet = [Float](repeating: level, count: 320)
      precondition(session.feed(i, rate: 16000, channels: 1, pcm: packet, count: packet.count))
    }
    session.stop()
    let result = try wait(session)
    precondition(result.count == 0 && result.folder == nil)
    precondition(result.meters.map(\.issue) == [.muted, .silent, .unrecognized])
    print("Live input feedback OK · muted, no signal and signal without words")
  }

  static func checkMix(_ assets: URL, _ out: URL, _ tracks: [StudioTrack]) throws {
    let config = StudioConfig(mode: "record", tracks: tracks, translate: false, output: out.path,
                              initialGain: [50, 100])
    let session = try StudioSession(config, resources: assets)
    let frameCount = 4800
    let pcm = [Float](repeating: 0.25, count: frameCount)
    precondition(!session.gain(201, track: 0) && !session.gain(100, track: 2))
    for value: UInt16 in [50, 0, 200] {
      if value != 50 { precondition(session.gain(value, track: 0)) }
      // A 100 ms synthetic packet ending immediately after unmute would
      // still belong to the muted interval. Advance the capture clock first.
      if value == 200 { Thread.sleep(forTimeInterval: 0.110) }
      for i in 0..<2 {
        precondition(session.feed(i, rate: 48000, channels: 1, pcm: pcm, count: pcm.count))
      }
    }
    session.stop()
    precondition(!session.gain(100, track: 0))
    let state = try wait(session)
    let folder = URL(fileURLWithPath: state.folder!)
    func read(_ file: String) throws -> [Float] {
      let wave = try AVAudioFile(forReading: folder.appendingPathComponent(file))
      let buf = AVAudioPCMBuffer(pcmFormat: wave.processingFormat, frameCapacity: UInt32(wave.length))!
      try wave.read(into: buf)
      return Array(UnsafeBufferPointer(start: buf.floatChannelData![0], count: Int(buf.frameLength)))
    }
    let a = try read("track-01.wav")
    let b = try read("track-02.wav")
    precondition(a.count == b.count && a.count >= 3 * frameCount)
    let samples = a.drop(while: { $0 == 0 }).prefix(3 * frameCount)
    precondition(samples.count == 3 * frameCount)
    for (i, sample) in samples.enumerated() {
      precondition(sample == [Float(0.125), 0, 0.5][i / frameCount])
    }
    precondition(b.filter { $0 == 0.25 }.count == 3 * frameCount)
    let player = try session.playback(at: 150, track: -1)
    let format = AVAudioFormat(standardFormatWithSampleRate: 48000, channels: 2)!
    var output = [Float](repeating: 0, count: 4800)
    let buffer = try StudioPlayback.next(player, format, pcm: &output)!
    precondition(buffer.frameLength == 2400)
    precondition(buffer.floatChannelData![0][100] == 0.125 && buffer.floatChannelData![1][100] == 0.125)
    let solo = try session.playback(at: 250, track: 0)
    let separate = try StudioPlayback.next(solo, format, pcm: &output)!
    precondition(separate.floatChannelData![0][100] == 0.5)
    try checkOfflineRender(buffer, separate)
    let cancelled = StudioAudioExport()
    cancelled.cancel()
    precondition((try? session.exportAudio(to: folder, track: -1, using: cancelled)) == nil)
    for (track, file) in [(-1, "mix.wav"), (0, "track-01.wav")] {
      let job = StudioAudioExport()
      let dest = try session.exportAudio(to: folder, track: track, using: job)
      precondition(job.progress == 100 && dest != folder)
      let wav = try AVAudioFile(forReading: dest.appendingPathComponent(file))
      precondition(wav.fileFormat.sampleRate == 48000 && wav.fileFormat.channelCount == 2)
      let result = try read(dest.lastPathComponent + "/" + file)
      let expected = track < 0 ? zip(a, b).map { ($0 + $1) * 0.5 } : a
      precondition(result == expected)
    }
    print("Stereo WAV mix, isolated track and cancellation OK")
    precondition((try? session.playback(at: 100, track: 2)) == nil)
    print("Stereo review OK · seek, solo and mix through the native player buffers")
    print("Mixer OK · 50%, mute and 200%, second track unchanged")
  }

  static func waitForRelease(_ sources: [StudioSource]) {
    let limit = DispatchTime.now() + 5
    while (try? StudioCapture.checkAvailable(sources)) == nil && DispatchTime.now() < limit {
      RunLoop.main.run(until: Date().addingTimeInterval(0.005))
    }
    precondition((try? StudioCapture.checkAvailable(sources)) != nil)
  }

  static func checkDeniedAudio(_ root: URL, _ tracks: [StudioTrack]) {
    final class DeniedInput: StudioInput {
      var stopped = false
      func prepare() throws { throw StudioError("denied") }
      func activate() { fatalError("Started after denial") }
      func attach(_ session: StudioSession) { fatalError("Attached after denial") }
      func check() {}
      func stop() { stopped = true }
    }
    let device = DeniedInput()
    let capture = StudioCapture { source, index in
      precondition(source == .system && index == 1, "Microphone opened before consent")
      return device
    }
    let output = root.appendingPathComponent("denied")
    let config = StudioConfig(mode: "record", tracks: tracks, translate: false, output: output.path)
    var failed = false
    capture.start(config: config, sources: [.microphone(""), .system], resources: root) { result in
      guard case .failure(let error) = result else { fatalError("Recording after denial") }
      precondition(error.localizedDescription == "denied")
      failed = true
    }
    let until = Date().addingTimeInterval(5)
    while !failed && Date() < until { RunLoop.main.run(until: Date().addingTimeInterval(0.02)) }
    waitForRelease([.system])
    precondition(failed && device.stopped && !FileManager.default.fileExists(atPath: output.path))
    print("System audio denial · no microphone, buffered audio or files")
  }

  // Real queues, session and WAV writer. Only the hardware boundary is fake.
  static func checkDeviceBarrier(_ assets: URL, _ folder: URL, _ tracks: [StudioTrack]) throws {
    final class Device: StudioInput {
      let pipe: StudioPipe
      let buffer: AVAudioPCMBuffer
      var activateDevice: () throws -> Void = {}
      var beforeAttach: ((StudioSession) -> Void)?
      var checkDevice: () throws -> Void = {}
      var closeDevice: () -> Void = {}
      var prepared = false
      var stops = 0
      var stopped: Bool { stops > 0 }
      init(_ index: Int) throws {
        let channels: AVAudioChannelCount = index == 0 ? 1 : 2
        pipe = try StudioPipe(index: index, rate: 48_000, channels: channels)
        buffer = AVAudioPCMBuffer(pcmFormat: AVAudioFormat(standardFormatWithSampleRate: 48_000,
                                                          channels: channels)!, frameCapacity: 480)!
        buffer.frameLength = 480
      }
      func packet(_ marker: Float) {
        let samples = buffer.floatChannelData!
        samples[0].update(repeating: marker, count: 480)
        if buffer.format.channelCount == 1 {
          pipe.push(buffer.audioBufferList, frames: 480)
        } else {
          // A distinct right channel exposes swaps, duplication and downmixing.
          for i in 0..<480 { samples[1][i] = i < 240 ? -marker : marker / 2 }
          pipe.pushTap(buffer.audioBufferList)
        }
      }
      func prepare() {
        prepared = true
        for _ in 0..<80 { packet(0.125) }
        precondition(pipe.received == 0)
      }
      func activate() throws { try activateDevice() }
      func attach(_ session: StudioSession) {
        beforeAttach?(session)
        pipe.attach(session)
        packet(0.25)
        precondition(pipe.received == (beforeAttach == nil ? 1 : 0))
      }
      func check() throws { try checkDevice() }
      func stop() { closeDevice(); pipe.finish(); stops += 1 }
    }
    func response(_ value: @autoclosure () -> Result<StudioSession, Error>?) -> Result<StudioSession, Error> {
      let limit = DispatchTime.now() + 5
      while value() == nil && DispatchTime.now() < limit {
        RunLoop.main.run(until: Date().addingTimeInterval(0.01))
      }
      guard let outcome = value() else { fatalError("Timed out opening synthetic devices") }
      return outcome
    }
    for scenario in ["cancel", "fail", "ready"] {
      let output = folder.appendingPathComponent("group-" + scenario)
      let inputs = try [Device(0), Device(1)]
      let capture = StudioCapture { _, i in inputs[i] }
      inputs[0].activateDevice = { [weak capture, weak tap = inputs[1]] in
        tap?.packet(0.125)
        precondition(tap?.pipe.received == 0)
        if scenario == "cancel" { precondition(capture?.cancelPreparation() == true) }
        if scenario == "fail" { throw StudioCaptureIssue.noInput }
      }
      let config = StudioConfig(mode: "record", tracks: tracks, translate: false, output: output.path)
      var outcome: Result<StudioSession, Error>?
      capture.start(config: config, sources: [.microphone("fixture"), .system], resources: assets) {
        outcome = $0
      }
      let result = response(outcome)
      if scenario != "ready" {
        guard case .failure = result else { fatalError("Unexpected recording during setup") }
        waitForRelease([.microphone("fixture"), .system])
        precondition(inputs.allSatisfy { $0.stopped && $0.pipe.received == 0 })
        precondition(!FileManager.default.fileExists(atPath: output.path))
        continue
      }
      let session = try result.get()
      capture.stop()
      let state = try wait(session)
      waitForRelease([.microphone("fixture"), .system])
      let project = URL(fileURLWithPath: state.folder!)
      for (name, channels) in [("track-01.wav", 1), ("track-02.wav", 2)] {
        let wave = try AVAudioFile(forReading: project.appendingPathComponent(name))
        precondition(Int(wave.processingFormat.channelCount) == channels)
        let buffer = AVAudioPCMBuffer(pcmFormat: wave.processingFormat, frameCapacity: UInt32(wave.length))!
        try wave.read(into: buffer)
        withExtendedLifetime(buffer) {
          let left = UnsafeBufferPointer(start: buffer.floatChannelData![0], count: Int(buffer.frameLength))
          precondition(left.filter { $0 != 0 } == [Float](repeating: 0.25, count: 480))
          if channels == 2 {
            let right = UnsafeBufferPointer(start: buffer.floatChannelData![1], count: left.count)
            precondition(zip(left, right).allSatisfy { ($0.0 == 0) == ($0.1 == 0) })
            let expected = [Float](repeating: -0.25, count: 240) + [Float](repeating: 0.125, count: 240)
            precondition(right.filter { $0 != 0 } == expected)
          }
        }
      }
    }
    print("Capture setup · no early samples, no files on cancellation or failure, first packets intact")
    print("Capture channels · mono preserved, distinct left and right markers aligned in stereo WAV")

    // A tap constructor is stuck before prepare(). Its canceled group must
    // not reserve the unopened microphone or interrupt a new capture on it.
    let opening = DispatchSemaphore(value: 0), answer = DispatchSemaphore(value: 0)
    let old = try Device(1), current = try Device(0)
    let stalled = StudioCapture { source, index in
      precondition(source == .system && index == 1)
      opening.signal()
      precondition(answer.wait(timeout: .now() + 10) == .success)
      return old
    }
    let abandoned = folder.appendingPathComponent("stalled")
    let config = StudioConfig(mode: "record", tracks: tracks, translate: false, output: abandoned.path)
    var pending: Result<StudioSession, Error>?
    stalled.start(config: config, sources: [.microphone("fixture"), .system], resources: assets) {
      pending = $0
    }
    precondition(opening.wait(timeout: .now() + 3) == .success && stalled.cancelPreparation())
    let active = StudioCapture { _, _ in current }
    var ready: Result<StudioSession, Error>?
    let next = StudioConfig(mode: "record", tracks: [tracks[0]], translate: false,
                            output: folder.appendingPathComponent("independent").path)
    active.start(config: next, sources: [.microphone("fixture")], resources: assets) { ready = $0 }
    let session = try response(ready).get()
    answer.signal()
    guard case .failure(let error) = response(pending), error as? StudioCaptureIssue == .cancelled else {
      fatalError("Canceled tap unexpectedly started")
    }
    waitForRelease([.system])
    precondition(old.stopped && !old.prepared && !FileManager.default.fileExists(atPath: abandoned.path))
    precondition(current.pipe.received == 1 && !current.stopped)
    try StudioCapture.checkAvailable([.system])
    active.stop()
    let state = try wait(session)
    waitForRelease([.microphone("fixture")])
    let wave = try AVAudioFile(forReading: URL(fileURLWithPath: state.folder!).appendingPathComponent("track-01.wav"))
    precondition(state.error.isEmpty && wave.length >= 480)
    print("Capture retry · independent input recorded while a canceled tap returned late")

    // Stall a device after the first tap is live. Stop must seal every
    // producer and finish the project before the driver is allowed to return.
    for stage in ["attach", "check", "stop"] {
      let entered = DispatchSemaphore(value: 0), resume = DispatchSemaphore(value: 0)
      let block = {
        entered.signal()
        precondition(resume.wait(timeout: .now() + 10) == .success)
      }
      let mic = try Device(0), tap = try Device(1)
      var attaching: StudioSession?
      switch stage {
      case "attach": mic.beforeAttach = { attaching = $0; block() }
      case "check": tap.checkDevice = { block(); throw StudioCaptureIssue.changed }
      default: mic.closeDevice = block
      }
      let capture = StudioCapture { _, index in index == 0 ? mic : tap }
      let sources: [StudioSource] = [.microphone("fixture"), .system]
      let config = StudioConfig(mode: "record", tracks: tracks, translate: false,
                                output: folder.appendingPathComponent("blocked-" + stage).path)
      var started: Result<StudioSession, Error>?
      capture.start(config: config, sources: sources, resources: assets) {
        precondition(started == nil)
        started = $0
      }
      if stage != "stop" { precondition(entered.wait(timeout: .now() + 5) == .success) }
      let live = try attaching ?? response(started).get()
      tap.packet(0.375)
      var completions: [Int] = []
      capture.stop { completions.append(1) }
      capture.stop { completions.append(2) }
      live.inputLink?.changed() // A configuration notification queued before the user stopped.
      if stage == "stop" { precondition(entered.wait(timeout: .now() + 3) == .success) }
      for _ in 0..<80 { mic.packet(0.75); tap.packet(0.75) }
      precondition(tap.pipe.received == 2 && mic.pipe.received == (stage == "attach" ? 0 : 1))
      let deadline = DispatchTime.now() + 5
      var end = try live.snapshot()
      while (!end.done || completions.count < 2) && DispatchTime.now() < deadline {
        RunLoop.main.run(until: Date().addingTimeInterval(0.01))
        end = try live.snapshot()
      }
      precondition(end.done && end.error.isEmpty && completions == [1, 2])
      let received = try response(started).get()
      precondition(received === live)
      precondition((try? StudioCapture.checkAvailable([.system])) == nil)
      let file = try AVAudioFile(forReading: URL(fileURLWithPath: end.folder!).appendingPathComponent("track-02.wav"))
      let pcm = AVAudioPCMBuffer(pcmFormat: file.processingFormat, frameCapacity: UInt32(file.length))!
      try file.read(into: pcm)
      withExtendedLifetime(pcm) {
        let frames = UnsafeBufferPointer(start: pcm.floatChannelData![0], count: Int(pcm.frameLength))
        let expected = [Float](repeating: 0.25, count: 480) + [Float](repeating: 0.375, count: 480)
        precondition(frames.filter { $0 != 0 } == expected)
      }
      resume.signal()
      waitForRelease(sources)
      precondition(mic.stops == 1 && tap.stops == 1 && tap.pipe.received == 2)
      if stage == "attach" { precondition(mic.pipe.received == 0) }
      print("Blocked \(stage) · 960 accepted frames intact, no post-stop packets, one close per device")
    }
  }

  static func main() {
    do { try run() }
    catch {
      FileHandle.standardError.write(Data((error.localizedDescription + "\n").utf8))
      exit(1)
    }
  }

  static func run() throws {
    let command = CommandLine.arguments.dropFirst().first
    if command == "--play-test-tone" { return try ProcessAudioCheck.playTone() }
    let checks = ["--offline-isolation", "--check-process-audio", "--check-process-audio-with-mic"]
    guard CommandLine.arguments.count <= 2,
          command.map({ !$0.hasPrefix("-") || checks.contains($0) }) ?? true else {
      throw StudioError("Укажи каталог ресурсов или один из режимов " + checks.joined(separator: ", "))
    }
    ProcessAudioCheck.checkAnalysis()
    checkTapBuffers()
    let temp = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
    try FileManager.default.createDirectory(at: temp, withIntermediateDirectories: true)
    defer { try? FileManager.default.removeItem(at: temp) }
    let root = URL(fileURLWithPath: FileManager.default.currentDirectoryPath)
    for (directory, target) in [("Models", ".build/Models"), ("Translations", "Vendor/Models")] {
      try FileManager.default.createSymbolicLink(
        at: temp.appendingPathComponent(directory), withDestinationURL: root.appendingPathComponent(target))
    }
    if command == "--check-process-audio" || command == "--check-process-audio-with-mic" {
      try ProcessAudioCheck.measure(temp, microphone: command == "--check-process-audio-with-mic")
      try FileManager.default.removeItem(at: temp)
      print("Temporary test folder removed")
      return
    }
    if command == nil || command == "--offline-isolation" {
      try ProcessAudioCheck.offline(temp)
      if command != nil { return }
    }
    let assets = command.map { URL(fileURLWithPath: $0) } ?? temp
    let ru = StudioTrack(name: "Микрофон", language: "ru")
    let en = StudioTrack(name: "Player", language: "en")
    checkDeniedAudio(temp, [ru, en])
    try checkDeviceBarrier(assets, temp, [ru, en])
    try checkMix(assets, temp, [ru, en])
    try checkEmptyInputs(assets)
    for (track, source, key) in [
      (ru, "Сегодня хорошая погода.", "weather"), (en, "The weather is nice today.", "погод")
    ] {
      let text = StudioConfig(mode: "text", tracks: [track], translate: true, text: source)
      let session = try StudioSession(text, resources: assets)
      let state = try wait(session)
      let cues = try session.cues()
      precondition(state.count == 1 && state.folder == nil && state.recent == cues)
      let matching = try session.cues(matching: "  " + key.uppercased())
      let indices = try session.cueIndices(matching: key.uppercased())
      precondition(indices == [0])
      let empty = try session.cues(matching: "missing-phrase-0000")
      precondition(matching == cues && empty.isEmpty)
      precondition(session.text(translated: true).lowercased().contains(key))
      try session.save(to: temp)
      let result = try session.snapshot()
      let folder = URL(fileURLWithPath: result.folder!)
      let translation = try String(contentsOf: folder.appendingPathComponent("translation.txt"),
                                   encoding: .utf8)
      precondition(translation.lowercased().contains(key))
    }
    let hasSpeech = ProcessInfo.processInfo.environment["DICKTATOR_TEST_SPEECH"] != nil
    let config = StudioConfig(mode: "record", tracks: [ru, en], translate: true, output: temp.path)
    let session = try StudioSession(config, resources: assets)
    let pipes = try [StudioPipe(index: 0, rate: 16000, channels: 1),
                     StudioPipe(index: 1, rate: 16000, channels: 2)]
    for pipe in pipes { pipe.attach(session) }
    session.pause(true)
    let paused = try session.snapshot()
    precondition(paused.paused)
    session.pause(false)
    let sources = try [samples("ru"), samples("en")]
    feed(pipes, sources)
    session.stop()
    let result = try wait(session)
    let folder = URL(fileURLWithPath: result.folder!)
    let mono = try AVAudioFile(forReading: folder.appendingPathComponent("track-01.wav"))
    let pair = try AVAudioFile(forReading: folder.appendingPathComponent("track-02.wav"))
    precondition(mono.processingFormat.channelCount == 1 && pair.processingFormat.channelCount == 2)
    precondition(mono.length == pair.length && mono.length >= Int64(sources.map(\.count).max()!))
    let levels = session.waveform() ?? []
    precondition(levels.count == 2 && levels.allSatisfy { $0.count == 2048 })
    precondition(levels.allSatisfy { ($0.max() ?? 0) > 0 } == hasSpeech)
    let archive = StudioConfig(mode: "file", tracks: [ru], translate: false,
                               input: folder.appendingPathComponent("session.dicktator").path)
    let opened = try StudioSession(archive, resources: folder)
    let restored = try opened.snapshot()
    let original = try session.cues()
    let replay = try opened.cues()
    precondition(restored.done && restored.restored?.tracks == [ru, en] && restored.restored?.audio == true)
    precondition(original == replay && restored.durationMs == result.durationMs)
    _ = try opened.playback(at: 15, track: 1)
    let timeout = Date().addingTimeInterval(5)
    while opened.waveform() == nil && Date() < timeout { Thread.sleep(forTimeInterval: 0.01) }
    let rebuilt = opened.waveform() ?? []
    precondition(rebuilt.count == levels.count)
    for (a, b) in zip(rebuilt, levels) {
      precondition(a.count == b.count && zip(a, b).allSatisfy { abs(Int($0) - Int($1)) <= 1 })
    }
    print("Independent waveform levels and project reload OK")
    print("Project OK · speech, tracks and seek without loading models")
    if hasSpeech {
      let cues = try session.cues()
      precondition(Set(cues.map(\.track)) == [0, 1])
      precondition(result.meters.allSatisfy { $0.issue == nil })
      for track in 0...1 {
        let indices = cues.indices.filter { cues[$0].track == track }
        let last = indices.last!
        let ms = cues[last].start
        precondition(opened.nearestRow(at: ms, solo: track, matches: nil) == last)
        precondition(opened.nearestRow(at: ms, solo: track, matches: indices) == indices.count - 1)
        precondition(opened.nearestRow(at: ms, solo: 1 - track, matches: indices) == nil)
      }
      precondition(opened.nearestRow(at: 0, solo: -1, matches: []) == nil)
      print("Located cues in solo and search results without playback")
      precondition(cues.allSatisfy { !$0.translated.isEmpty })
      try opened.revise([StudioCorrection(index: 0, original: "Правка", translated: "Edit")],
                        destination: nil)
      let saved = try opened.snapshot()
      let revision = StudioConfig(mode: "file", tracks: [ru], translate: false,
                                  input: folder.appendingPathComponent(saved.revision!).path)
      let edited = try StudioSession(revision, resources: folder)
      let after = try edited.cues()
      precondition(after[0].original == "Правка" && after[0].start == original[0].start)
      precondition(after[0].translated == "Edit" && saved.hasTranslation)
      _ = try edited.playback(at: 15, track: 1)
      let unchanged = try StudioSession(archive, resources: folder).cues()
      precondition(unchanged == original)
      print("Correction saved and playable. Original unchanged.")
    } else {
      precondition(result.count == 0 && result.meters.map(\.issue) == [.silent, .silent])
    }
    print("Studio OK · real models, RU ↔ EN, pause, FIFO, \(mono.length) frames, \(result.count) cues")
  }
}
