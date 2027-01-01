import AVFoundation
import Foundation
import XCTest

@testable import DickTator

final class StudioOverrunTests: XCTestCase {
  func testDeviceTimestampsUseFirstFrameAndRespectDriverTiming() throws {
    let pipe = try StudioPipe(index: 0, rate: 48_000, channels: 2)
    let now = AVAudioTime.hostTime(forSeconds: 60)
    let span = AVAudioTime.hostTime(forSeconds: 0.040)
    let packet = StudioPipe.DevicePacket.microphone(1920)
    let expected = now - span
    // Keep both driver latency and an early callback within Rust's 20 ms tolerance.
    for age in [0.020, 0.025, 0.065, 30, 31] {
      let first = now - AVAudioTime.hostTime(forSeconds: age)
      XCTAssertEqual(pipe.firstHostTime(first, packet: packet, now: now), first)
    }
    for invalid in [0, now + 1, now - AVAudioTime.hostTime(forSeconds: 0.019), UInt64.max] {
      XCTAssertEqual(pipe.firstHostTime(invalid, packet: packet, now: now), expected)
    }
    XCTAssertEqual(pipe.firstHostTime(0, packet: packet, now: span - 1), 0)
    XCTAssertEqual(pipe.firstHostTime(0, packet: .microphone(0), now: now), 0)
    XCTAssertEqual(pipe.firstHostTime(0, packet: .microphone(.max), now: now), 0)

    for interleaved in [true, false] {
      let format = try XCTUnwrap(AVAudioFormat(commonFormat: .pcmFormatFloat32, sampleRate: 48_000,
                                              channels: 2, interleaved: interleaved))
      let buffer = try XCTUnwrap(AVAudioPCMBuffer(pcmFormat: format, frameCapacity: 1920))
      buffer.frameLength = buffer.frameCapacity
      let audio = buffer.audioBufferList
      withExtendedLifetime(buffer) {
        XCTAssertEqual(pipe.firstHostTime(0, packet: .tap(audio), now: now), expected)
        XCTAssertEqual(pipe.firstHostTime(expected - 1, packet: .tap(audio), now: now), expected - 1)
        var invalid = audio.pointee
        func rejected() {
          let stamp = withUnsafePointer(to: &invalid) {
            pipe.firstHostTime(0, packet: .tap($0), now: now)
          }
          XCTAssertEqual(stamp, 0)
        }
        invalid.mNumberBuffers = 1
        invalid.mBuffers.mNumberChannels = 0
        rejected()
        invalid.mBuffers.mNumberChannels = .max
        rejected()
        invalid.mBuffers.mNumberChannels = 1
        invalid.mBuffers.mDataByteSize = .max
        rejected()
        invalid.mBuffers.mDataByteSize = 4
        invalid.mBuffers.mData = nil
        rejected()
        invalid.mBuffers = audio.pointee.mBuffers
        invalid.mNumberBuffers = 0
        rejected()
      }
    }
  }

  // Hold the consumers independently so the FIFO really fills before its
  // signal runs. No audio devices, permissions or playback are involved.
  private final class Input: StudioInput {
    let pipe: StudioPipe
    let target = DispatchQueue(label: "StudioOverrunTests.delivery")
    let release = DispatchSemaphore(value: 0)
    let stopping = DispatchSemaphore(value: 0)

    init(_ index: Int) throws {
      pipe = try StudioPipe(index: index, rate: 192_000, channels: 1, target: target)
    }
    func prepare() {}
    func activate() {}
    func check() {}
    func attach(_ session: StudioSession) { pipe.attach(session) }
    func stop() {
      stopping.signal()
      pipe.finish()
    }
    func hold() {
      target.async { [release] in
        XCTAssertEqual(release.wait(timeout: .now() + 10), .success)
      }
    }
  }

  func testQueuedDeviceAudioCrossingPauseExcludesThePausedPacket() throws {
    try queuedTransition(pause: true)
  }

  func testQueuedDeviceAudioCrossingMutePreservesBothAudiblePacketsInPlace() throws {
    try queuedTransition(pause: false)
  }

  func testAnUnstampedCallbackJustAfterUnmuteOrResumeCannotLeakEarlierAudio() throws {
    try queuedTransition(pause: false, delayedCallback: true)
    try queuedTransition(pause: true, delayedCallback: true)
  }

  private func queuedTransition(pause: Bool, delayedCallback: Bool = false) throws {
    let resources = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
      .deletingLastPathComponent().deletingLastPathComponent().appendingPathComponent(".build")
    let output = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
    try FileManager.default.createDirectory(at: output, withIntermediateDirectories: false)
    defer { try? FileManager.default.removeItem(at: output) }
    let config = StudioConfig(mode: "record", tracks: [.init(name: "Input", language: "en")],
                              translate: false, output: output.path)
    let session = try StudioSession(config, resources: resources)
    defer { session.stop() }
    let queue = DispatchQueue(label: "Studio.delayed.input")
    let pipe = try StudioPipe(index: 0, rate: 16_000, channels: 1, target: queue)
    let format = try XCTUnwrap(AVAudioFormat(standardFormatWithSampleRate: 16_000, channels: 1))
    let audio = try XCTUnwrap(AVAudioPCMBuffer(pcmFormat: format, frameCapacity: 160))
    audio.frameLength = audio.frameCapacity
    let data = try XCTUnwrap(audio.floatChannelData)[0]
    pipe.attach(session)

    // Keep the consumer behind all three callbacks, including the one entirely
    // inside Pause or Mute. Gaps separate 10 ms packets from transition edges.
    let unblock = DispatchSemaphore(value: 0)
    queue.async { XCTAssertEqual(unblock.wait(timeout: .now() + 10), .success) }
    func receive(_ marker: Float, estimated: Bool = false) -> UInt64 {
      data.update(repeating: marker, count: 160)
      Thread.sleep(forTimeInterval: 0.030)
      let first = pipe.firstHostTime(0, packet: .microphone(160))
      pipe.push(audio.audioBufferList, frames: 160, hostTime: first, estimated: estimated)
      Thread.sleep(forTimeInterval: 0.020)
      return first
    }
    let a = receive(0.125)
    if pause { session.pause(true) }
    else { XCTAssertTrue(session.gain(0, track: 0)) }
    _ = receive(0.5)
    if pause { session.pause(false) }
    else { XCTAssertTrue(session.gain(100, track: 0)) }
    if delayedCallback {
      // Missing hardware time: the driver may have held this packet during
      // the pause or mute. Drain it together with a later, safe callback.
      _ = receive(0.75, estimated: true)
      Thread.sleep(forTimeInterval: 0.450)
    }
    let c = receive(0.25, estimated: delayedCallback)
    unblock.signal()
    pipe.finish()
    session.stop()

    let deadline = DispatchTime.now() + 20
    var state = try session.snapshot()
    while !state.done && DispatchTime.now() < deadline {
      Thread.sleep(forTimeInterval: 0.01)
      state = try session.snapshot()
    }
    XCTAssertTrue(state.done)
    XCTAssertEqual(state.error, "")
    let project = URL(fileURLWithPath: try XCTUnwrap(state.folder))
    let wav = try AVAudioFile(forReading: project.appendingPathComponent("track-01.wav"))
    let result = try XCTUnwrap(AVAudioPCMBuffer(
      pcmFormat: wav.processingFormat, frameCapacity: AVAudioFrameCount(wav.length)))
    try wav.read(into: result)
    try withExtendedLifetime(result) {
      let data = try XCTUnwrap(result.floatChannelData)[0]
      let pcm = UnsafeBufferPointer(start: data, count: Int(result.frameLength))
      let signals = pcm.filter { $0 != 0 }
      XCTAssertEqual(signals.count, 320)
      XCTAssertTrue(signals.prefix(160).allSatisfy { $0 == 0.125 })
      XCTAssertTrue(signals.suffix(160).allSatisfy { $0 == 0.25 })
      if !pause {
        // Muting leaves the timeline intact. Allow up to 5 ms of jitter
        // across the two host-time conversions, less than one packet.
        let first = try XCTUnwrap(pcm.firstIndex(of: 0.125))
        let last = try XCTUnwrap(pcm.firstIndex(of: 0.25))
        let separation = Int((AVAudioTime.seconds(forHostTime: c - a) * 16_000).rounded())
        XCTAssertLessThan(abs(last - first - separation), 80)
      }
    }
  }

  func testOverflowDrainsBothSourcesBeforeReportingTheError() throws {
    try overflow(stopFirst: false)
    try overflow(stopFirst: true)
  }

  func testExpiredDevicePacketStopsBothSourcesWithoutReplayingMutedAudio() throws {
    let now = mach_absolute_time()
    let age = AVAudioTime.hostTime(forSeconds: 31)
    guard now > age else { throw XCTSkip("A 31-second-old device stamp needs 31 seconds of uptime") }
    try overflow(stopFirst: false, expiredAt: now - age)
    try overflow(stopFirst: true, expiredAt: now - age)
  }

  private func startPair(_ inputs: [Input], capture: StudioCapture, in folder: URL) throws -> StudioSession {
    let resources = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
      .deletingLastPathComponent().deletingLastPathComponent().appendingPathComponent(".build")
    try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: false)
    let tracks = ["First", "Second"].map { StudioTrack(name: $0, language: "en") }
    let config = StudioConfig(mode: "record", tracks: tracks, translate: false, output: folder.path)
    let sources = inputs.map { _ in StudioSource.microphone(UUID().uuidString) }
    var reply: Result<StudioSession, Error>?
    capture.start(config: config, sources: sources, resources: resources) { reply = $0 }
    let deadline = DispatchTime.now() + 5
    while reply == nil && DispatchTime.now() < deadline {
      RunLoop.main.run(until: Date().addingTimeInterval(0.005))
    }
    return try XCTUnwrap(reply).get()
  }

  func testStopFreezesBothTracksBeforeWaitingForQueuedAudio() throws {
    let folder = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
    defer { try? FileManager.default.removeItem(at: folder) }
    let inputs = try [Input(0), Input(1)]
    let capture = StudioCapture { _, i in inputs[i] }
    defer { capture.stop() }
    let session = try startPair(inputs, capture: capture, in: folder)
    let format = try XCTUnwrap(AVAudioFormat(standardFormatWithSampleRate: 192_000, channels: 1))
    let buffer = try XCTUnwrap(AVAudioPCMBuffer(pcmFormat: format, frameCapacity: 1920))
    buffer.frameLength = buffer.frameCapacity
    let samples = try XCTUnwrap(buffer.floatChannelData)[0]
    let markers: [Float] = [0.125, 0.25]
    let stoppedAt: Int
    do {
      inputs[1].hold()
      defer { inputs[1].release.signal() }
      Thread.sleep(forTimeInterval: 0.030)
      let first = inputs[0].pipe.firstHostTime(0, packet: .microphone(buffer.frameLength))
      for (i, input) in inputs.enumerated() {
        samples.update(repeating: markers[i], count: Int(buffer.frameLength))
        input.pipe.push(buffer.audioBufferList, frames: buffer.frameLength, hostTime: first)
      }
      Thread.sleep(forTimeInterval: 0.020)
      capture.stop()
      stoppedAt = try session.snapshot().durationMs
      // The second packet is still queued. Neither waiting for it nor
      // another Stop may add time or allow a late mixer change.
      Thread.sleep(forTimeInterval: 0.600)
      capture.stop()
      XCTAssertEqual(try session.snapshot().durationMs, stoppedAt)
      XCTAssertFalse(session.gain(100, track: 1))
    }

    let deadline = DispatchTime.now() + 15
    var state = try session.snapshot()
    while !state.done && DispatchTime.now() < deadline {
      Thread.sleep(forTimeInterval: 0.01)
      state = try session.snapshot()
    }
    XCTAssertTrue(state.done)
    XCTAssertEqual(state.error, "")
    XCTAssertEqual(state.durationMs, stoppedAt)
    let project = URL(fileURLWithPath: try XCTUnwrap(state.folder))
    for (i, marker) in markers.enumerated() {
      let wav = try AVAudioFile(forReading: project.appendingPathComponent("track-0\(i + 1).wav"))
      XCTAssertLessThan(abs(Double(wav.length) / 192 - Double(stoppedAt)), 1.1)
      let audio = try XCTUnwrap(AVAudioPCMBuffer(
        pcmFormat: wav.processingFormat, frameCapacity: AVAudioFrameCount(wav.length)))
      try wav.read(into: audio)
      try withExtendedLifetime(audio) {
        let data = try XCTUnwrap(audio.floatChannelData)[0]
        let signal = UnsafeBufferPointer(start: data, count: Int(audio.frameLength)).filter { $0 != 0 }
        XCTAssertEqual(signal.count, 1920)
        XCTAssertTrue(signal.allSatisfy { $0 == marker })
      }
    }
  }

  private func overflow(stopFirst: Bool, expiredAt: UInt64? = nil) throws {
    let folder = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
    defer { try? FileManager.default.removeItem(at: folder) }
    let inputs = try [Input(0), Input(1)]
    let capture = StudioCapture { _, i in inputs[i] }
    defer { capture.stop() }
    let session = try startPair(inputs, capture: capture, in: folder)
    let format = try XCTUnwrap(AVAudioFormat(standardFormatWithSampleRate: 192_000, channels: 1))
    let buffer = try XCTUnwrap(AVAudioPCMBuffer(pcmFormat: format, frameCapacity: 8192))
    buffer.frameLength = buffer.frameCapacity
    let samples = try XCTUnwrap(buffer.floatChannelData)[0]
    func push(_ input: Input, _ marker: Int, hostTime: UInt64 = 0) {
      samples.update(repeating: Float(marker) / 128, count: Int(buffer.frameLength))
      input.pipe.push(buffer.audioBufferList, frames: buffer.frameLength, hostTime: hostTime)
    }
    for input in inputs { input.hold() }
    push(inputs[1], 64)
    if let expiredAt {
      // Simulate a long queue delay without waiting 31 s. Marker 33 was
      // accepted while muted. Valid untimed packets behind it still drain.
      XCTAssertTrue(session.gain(0, track: 0))
      push(inputs[0], 33, hostTime: expiredAt)
      XCTAssertTrue(session.gain(100, track: 0))
      Thread.sleep(forTimeInterval: 0.060)
      push(inputs[0], 1)
      push(inputs[0], 2)
      XCTAssertEqual(inputs[0].pipe.received, 3)
    } else {
      for marker in 1...32 { push(inputs[0], marker) }
      buffer.frameLength = 1
      push(inputs[0], 33)
      XCTAssertEqual(inputs[0].pipe.received, 32)
    }
    if stopFirst { capture.stop() }
    inputs[0].release.signal()
    // The other source must be sealed even while its consumer is blocked.
    let stopped = inputs[1].stopping.wait(timeout: .now() + 5)
    push(inputs[1], 65)
    inputs[1].release.signal()
    XCTAssertEqual(stopped, .success)
    XCTAssertEqual(inputs[1].pipe.received, 1)
    if stopped != .success { capture.stop() }

    let finish = DispatchTime.now() + 15
    var state = try session.snapshot()
    while !state.done && DispatchTime.now() < finish {
      Thread.sleep(forTimeInterval: 0.01)
      state = try session.snapshot()
    }
    XCTAssertTrue(state.done)
    XCTAssertEqual(state.error, StudioCaptureIssue.overrun.rawValue)
    let project = URL(fileURLWithPath: try XCTUnwrap(state.folder))
    let firstCount = expiredAt == nil ? 32 : 2
    for (file, count) in [("track-01.wav", firstCount), ("track-02.wav", 1)] {
      let wav = try AVAudioFile(forReading: project.appendingPathComponent(file))
      let audio = try XCTUnwrap(AVAudioPCMBuffer(
        pcmFormat: wav.processingFormat, frameCapacity: AVAudioFrameCount(wav.length)))
      try wav.read(into: audio)
      // Allow the writer's alignment silence, but no lost, repeated or
      // reordered input samples and neither rejected marker.
      try withExtendedLifetime(audio) {
        let data = try XCTUnwrap(audio.floatChannelData)[0]
        var received = 0
        for i in 0..<Int(audio.frameLength) where data[i] != 0 {
          let marker = count == 1 ? 64 : 1 + received / 8192
          guard data[i] == Float(marker) / 128 else { return XCTFail("Unexpected PCM in \(file)") }
          received += 1
        }
        XCTAssertEqual(received, 8192 * count)
      }
    }
  }
}
