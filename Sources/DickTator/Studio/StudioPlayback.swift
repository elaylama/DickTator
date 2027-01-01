import AVFoundation
import Core
import Foundation

/// One cancellable, short queue of stereo buffers. Only the worker touches
/// the player and engine. Decoder I/O never runs in an audio render callback.
final class StudioPlayback: @unchecked Sendable {
  private static let queue = DispatchQueue(label: "DickTator.review", qos: .userInitiated)
  private let gate = NSLock()
  private var cancelled = false
  private var stopped: Bool { gate.withLock { cancelled } }
  private let unavailable = StudioError(tr("Звук недоступен. Проверь устройство вывода.",
                                           "Audio is unavailable. Check your output device."))

  func cancel() { gate.withLock { cancelled = true } }

  func play(
    session: StudioSession, from start: Int, track: Int,
    position: @escaping @MainActor (Int) -> Void,
    done: @escaping @MainActor (String?) -> Void
  ) {
    Self.queue.async { [self] in
      guard !stopped else { return }
      do {
        let reader = try session.playback(at: start, track: track)
        try render(reader, from: start, position: position)
        DispatchQueue.main.async { [self] in if !stopped { done(nil) } }
      } catch {
        let message = (error as? StudioError)?.localizedDescription ?? unavailable.localizedDescription
        DispatchQueue.main.async { [self] in if !stopped { done(message) } }
      }
    }
  }

  /// Also used by the hardware-free integration test.
  static func next(_ reader: StudioPlayer, _ format: AVAudioFormat, pcm: inout [Float]) throws
    -> AVAudioPCMBuffer?
  {
    let n = try reader.read(into: &pcm)
    if n == 0 { return nil }
    guard let buffer = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: UInt32(n)),
      let data = buffer.floatChannelData, format.channelCount == 2, !format.isInterleaved
    else {
      throw StudioError(tr("Не удалось подготовить звук для воспроизведения.",
                           "Couldn’t prepare audio for playback."))
    }
    buffer.frameLength = UInt32(n)
    for i in 0..<n {
      data[0][i] = pcm[2 * i]
      data[1][i] = pcm[2 * i + 1]
    }
    return buffer
  }

  private func render(
    _ reader: StudioPlayer, from start: Int,
    position: @escaping @MainActor (Int) -> Void
  ) throws {
    guard !stopped, let format = AVAudioFormat(standardFormatWithSampleRate: 48000, channels: 2)
    else { throw unavailable }
    let engine = AVAudioEngine()
    let node = AVAudioPlayerNode()
    engine.attach(node)
    guard engine.outputNode.outputFormat(forBus: 0).channelCount > 0 else { throw unavailable }
    engine.connect(node, to: engine.mainMixerNode, format: format)
    defer {
      node.stop()
      engine.stop()
    }
    engine.prepare()
    try engine.start()
    let limit = 12
    let slots = DispatchSemaphore(value: limit)
    func reserve() throws -> Bool {
      let deadline = DispatchTime.now() + .seconds(5)
      while !stopped {
        if slots.wait(timeout: .now() + .milliseconds(15)) == .success { return !stopped }
        if !engine.isRunning || DispatchTime.now() >= deadline { throw unavailable }
      }
      return false
    }
    var frames = 0
    var pcm = [Float](repeating: 0, count: 4800)
    while try reserve() {
      let buffer = try autoreleasepool { try Self.next(reader, format, pcm: &pcm) }
      guard let buffer else {
        slots.signal()
        break
      }
      guard !stopped else { return }
      guard engine.isRunning else { throw unavailable }
      let first = frames == 0
      frames += Int(buffer.frameLength)
      let current = start + frames / 48
      node.scheduleBuffer(buffer, completionCallbackType: .dataPlayedBack) { [self] _ in
        slots.signal()
        DispatchQueue.main.async { [self] in if !stopped { position(current) } }
      }
      if first { node.play() }
    }
    // Drain already scheduled sound before stopping the engine at EOF.
    for _ in 0..<limit {
      guard try reserve() else { return }
    }
  }
}
