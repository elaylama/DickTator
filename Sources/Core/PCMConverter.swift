import AVFoundation
import CTinyASR

public enum AudioIssue: Error { case format, conversion, input, overflow }

/// One converter per stream. Drain delayed samples once after the last buffer.
public final class PCMConverter {
  private let converter: AVAudioConverter
  private let output: AVAudioPCMBuffer
  private let stereo: OpaquePointer?

  public init(_ source: AVAudioFormat) throws {
    // Direct mono conversion can discard a right-only stereo microphone.
    // Resample both sides before asking the shared speech mixer for mono.
    let channels: AVAudioChannelCount = source.channelCount == 2 ? 2 : 1
    guard source.sampleRate > 0, source.channelCount > 0,
      let format = AVAudioFormat(standardFormatWithSampleRate: 16_000, channels: channels),
      let converter = AVAudioConverter(from: source, to: format),
      let output = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: 4096)
    else { throw AudioIssue.format }
    self.converter = converter
    self.output = output
    stereo = channels == 2 ? dictation_stereo_new() : nil
    guard channels == 1 || stereo != nil else { throw AudioIssue.conversion }
  }
  deinit { dictation_stereo_free(stereo) }

  private func mix(_ handle: OpaquePointer, frames: Int, into samples: inout [Float]) throws {
    guard let planes = output.floatChannelData else { throw AudioIssue.conversion }
    var written = 0
    guard let mono = dictation_stereo_push(handle, planes[0], planes[1], frames, &written)
    else { throw AudioIssue.conversion }
    if written > 0 {
      samples.append(contentsOf: UnsafeBufferPointer(start: mono, count: written))
    }
  }

  public func convert(_ buffer: AVAudioPCMBuffer?) throws -> [Float] {
    var next = buffer
    var samples = [Float]()
    if let buffer {
      guard buffer.format == converter.inputFormat else { throw AudioIssue.format }
      samples.reserveCapacity(
        Int(ceil(Double(buffer.frameLength) * 16000 / buffer.format.sampleRate)) + 32)
    }
    while true {
      var error: NSError?
      output.frameLength = 0
      let status = converter.convert(to: output, error: &error) { _, flag in
        guard let part = next else {
          flag.pointee = buffer == nil ? .endOfStream : .noDataNow
          return nil
        }
        next = nil
        flag.pointee = .haveData
        return part
      }
      guard status != .error, error == nil, let channel = output.floatChannelData?[0]
      else { throw AudioIssue.conversion }
      if let stereo {
        if output.frameLength > 0 {
          try mix(stereo, frames: Int(output.frameLength), into: &samples)
        }
      } else {
        for i in 0..<Int(output.frameLength) {
          let x = channel[i]
          samples.append(x.isFinite ? min(1, max(-1, x)) : 0)
        }
      }
      if status != .haveData || output.frameLength == 0 {
        if buffer == nil, let stereo { try mix(stereo, frames: 0, into: &samples) }
        return samples
      }
    }
  }
}
