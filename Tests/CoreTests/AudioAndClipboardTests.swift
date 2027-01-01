import AVFoundation
import AppKit
import AudioFIFO
import XCTest

@testable import Core

final class AudioAndClipboardTests: XCTestCase {
  func testResampling() throws {
    for rate in [16000, 44100, 48000, 96000] {
      let format = try XCTUnwrap(
        AVAudioFormat(standardFormatWithSampleRate: Double(rate), channels: 2))
      let converter = try PCMConverter(format)
      let frames = rate / 10
      let buffer = try XCTUnwrap(
        AVAudioPCMBuffer(pcmFormat: format, frameCapacity: AVAudioFrameCount(frames)))
      buffer.frameLength = buffer.frameCapacity
      for i in 0..<frames {
        for channel in 0..<2 {
          buffer.floatChannelData![channel][i] = Float(1.5 * sin(Double(i) * 0.1))
        }
      }
      var output: [Float] = []
      for _ in 0..<10 { output += try converter.convert(buffer) }
      output += try converter.convert(nil)
      XCTAssertEqual(Double(output.count), 16000, accuracy: 10)
      XCTAssertTrue(output.contains { $0 > 0.9 })
      XCTAssertTrue(output.allSatisfy { abs($0) <= 1 })
    }
  }

  func testStereoDictationKeepsRightOnlyAudioAndReversedPolarity() throws {
    for rate in [16_000, 44_100, 48_000] {
      let format = try XCTUnwrap(
        AVAudioFormat(standardFormatWithSampleRate: Double(rate), channels: 2))
      for (left, right): (Float, Float) in [(0, 1), (1, 0), (1, -1), (1, -0.95), (1, 1)] {
        let converter = try PCMConverter(format)
        let buffer = try XCTUnwrap(AVAudioPCMBuffer(pcmFormat: format, frameCapacity: 337))
        var samples = [Float]()
        let frames = rate / 2 + rate / 200
        var start = 0
        while start < frames {
          let count = min(337, frames - start)
          buffer.frameLength = AVAudioFrameCount(count)
          let channels = try XCTUnwrap(buffer.floatChannelData)
          for i in 0..<count {
            let sample = Float(sin(2 * .pi * 520 * Double(i + start) / Double(rate))) * 0.4
            channels[0][i] = left * sample
            channels[1][i] = right * sample
          }
          samples += try converter.convert(buffer)
          start += count
        }
        samples += try converter.convert(nil)
        XCTAssertEqual(Double(samples.count), 8080, accuracy: 10)
        // A single occupied channel should retain the input power, too.
        XCTAssertGreaterThan(samples.reduce(0) { $0 + $1 * $1 } / Float(samples.count), 0.06)
        XCTAssertTrue(samples.allSatisfy { $0.isFinite && abs($0) <= 1 })
      }
    }
  }

  func testAudioFIFO() throws {
    let q = try XCTUnwrap(fifo_create(1))
    defer { fifo_destroy(q) }
    let format = try XCTUnwrap(AVAudioFormat(standardFormatWithSampleRate: 48000, channels: 1))
    let buf = try XCTUnwrap(AVAudioPCMBuffer(pcmFormat: format, frameCapacity: 8192))
    buf.frameLength = 32
    for i in 0..<1000 {
      buf.floatChannelData![0][0] = Float(i)
      fifo_push(q, buf.audioBufferList, buf.frameLength)
      buf.floatChannelData![0][0] = -1
      XCTAssertEqual(fifo_read(q, buf.mutableAudioBufferList), 32)
      XCTAssertEqual(buf.floatChannelData![0][0], Float(i))
    }
    // An empty tap can confirm its own progress without consuming a PCM
    // slot, provided the callback carries a valid first-frame timestamp.
    var empty = buf.audioBufferList.pointee
    empty.mBuffers.mDataByteSize = 0
    withUnsafePointer(to: &empty) { data in
      fifo_push_tap(q, data, 901, true)
      XCTAssertEqual(fifo_idle_time(q), 0)
      fifo_push_tap(q, data, 902, false)
      XCTAssertEqual(fifo_idle_time(q), 902)
      fifo_enable(q, false)
      fifo_push_tap(q, data, 903, false)
      XCTAssertEqual(fifo_idle_time(q), 902)
      fifo_enable(q, true)
    }
    // Begin away from the ring boundary. Each full pass must preserve
    // packet boundaries and host times, including packets split at wrap.
    let budget = 32 * 8192
    var pcm = [Float](repeating: 0, count: 8192)
    for size in [64, 128, 256, 1024, 4800, 8192] {
      let starts = stride(from: 0, to: budget, by: size)
      for offset in starts {
        let frames = min(size, budget - offset)
        buf.frameLength = AVAudioFrameCount(frames)
        buf.floatChannelData![0][frames - 1] = Float(offset + 1)
        fifo_push_at(q, buf.audioBufferList, buf.frameLength, UInt64(offset) + 17_000_000_001, offset.isMultiple(of: 3))
      }
      fifo_enable(q, false)
      fifo_push(q, buf.audioBufferList, buf.frameLength)
      XCTAssertFalse(fifo_failed(q))
      for offset in starts {
        var time: UInt64 = 0
        let frames = min(size, budget - offset)
        var estimated = false
        XCTAssertEqual(fifo_read_pcm(q, &pcm, 8192, &time, &estimated), UInt32(frames))
        XCTAssertEqual(estimated, offset.isMultiple(of: 3))
        XCTAssertEqual(time, UInt64(offset) + 17_000_000_001)
        XCTAssertEqual(pcm[frames - 1], Float(offset + 1))
      }
      XCTAssertEqual(fifo_read_pcm(q, &pcm, 8192, nil, nil), 0)
      fifo_enable(q, true)
    }
    buf.frameLength = 8192
    for _ in 0..<32 { fifo_push(q, buf.audioBufferList, buf.frameLength) }
    XCTAssertFalse(fifo_failed(q))
    fifo_push(q, buf.audioBufferList, 1)
    XCTAssertTrue(fifo_failed(q))
    fifo_cancel(q)
    XCTAssertTrue(fifo_cancelled(q))
  }

  func testClipboardWithMultipleTypes() throws {
    let board = NSPasteboard.withUniqueName()
    defer { board.releaseGlobally() }
    let item = NSPasteboardItem()
    item.setString("Оригинал", forType: .string)
    let custom = NSPasteboard.PasteboardType("ru.elaylama.dicktator.test")
    item.setData(Data([42, 7]), forType: custom)
    board.writeObjects([item])
    let tx = try XCTUnwrap(PasteTransaction("Проверка", board: board))
    XCTAssertTrue(tx.active)
    XCTAssertEqual(board.string(forType: .string), "Проверка")
    for marker in ["TransientType", "ConcealedType"] {
      XCTAssertTrue(board.types?.contains(.init("org.nspasteboard." + marker)) == true)
    }
    tx.restore()
    XCTAssertEqual(board.string(forType: .string), "Оригинал")
    XCTAssertEqual(board.data(forType: custom), Data([42, 7]))
  }
  func testClipboardRaceAndPrivateItem() throws {
    let board = NSPasteboard.withUniqueName()
    defer { board.releaseGlobally() }
    let tx = try XCTUnwrap(PasteTransaction("Проверка", board: board))
    board.clearContents()
    board.setString("Новая копия", forType: .string)
    tx.restore()
    XCTAssertEqual(board.string(forType: .string), "Новая копия")
    board.clearContents()
    board.setData(Data(), forType: .init("org.nspasteboard.ConcealedType"))
    let before = board.changeCount
    XCTAssertNil(PasteTransaction("Тест", board: board))
    XCTAssertEqual(before, board.changeCount)
  }
}
