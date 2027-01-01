import CryptoKit
import Foundation

enum UpdateError: Error, Equatable {
  case network, rateLimited, invalidRelease, integrity, storage, open
}

struct GitHubUpdate: Equatable, Sendable {
  static let latest = URL(
    string: "https://api.github.com/repos/elaylama/DickTator/releases/latest")!
  static let releases = URL(string: "https://github.com/elaylama/DickTator/releases")!
  let version: String
  let asset: URL
  let size: Int64
  let sha256: String

  static var installed: String {
    let info = Bundle.main.infoDictionary
    guard let version = info?["CFBundleShortVersionString"] as? String else { return "" }
    if let build = info?["DickTatorPreview"] as? Int, build > 0 {
      return "\(version)-preview.\(build)"
    }
    return version
  }

  private struct Release: Decodable {
    let tag_name: String
    let draft, prerelease: Bool
    let assets: [Asset]
    struct Asset: Decodable {
      let name, state, browser_download_url: String
      let size: Int64
      let digest: String?
    }
  }

  // Accept vMAJOR.MINOR[.PATCH] only. Treat 0.3 and 0.3.0 as the same version.
  private static func components(_ version: String) throws -> [Int] {
    let parts = version.split(separator: ".", omittingEmptySubsequences: false)
    guard (2...3).contains(parts.count) else { throw UpdateError.invalidRelease }
    let numbers = try parts.map { part -> Int in
      guard part.count <= 6, let n = Int(part), n >= 0, String(n) == part else {
        throw UpdateError.invalidRelease
      }
      return n
    }
    return numbers.count == 2 ? numbers + [0] : numbers
  }

  static func available(in data: Data, current: String) throws -> GitHubUpdate? {
    guard let release = try? JSONDecoder().decode(Release.self, from: data),
      !release.draft, !release.prerelease, release.tag_name.first == "v"
    else { throw UpdateError.invalidRelease }
    let version = String(release.tag_name.dropFirst())
    // Only the local build can be a preview. Remote artifacts still need a
    // strictly numeric stable release tag from the upstream repository.
    let installed = current.components(separatedBy: "-preview.")
    let preview = installed.count == 2
    if preview {
      guard let n = Int(installed[1]), n > 0, String(n) == installed[1] else {
        throw UpdateError.invalidRelease
      }
    } else if installed.count != 1 { throw UpdateError.invalidRelease }
    let local = try components(installed[0])
    let offered = try components(version)
    guard local.lexicographicallyPrecedes(offered) || (preview && offered == local) else { return nil }

    let url = releases.appending(path: "download/v\(version)/DickTator.dmg")
    let images = release.assets.filter { $0.name == "DickTator.dmg" }
    guard images.count == 1, let image = images.first, image.state == "uploaded",
      image.browser_download_url == url.absoluteString, (1...134_217_728).contains(image.size),
      let digest = image.digest, digest.hasPrefix("sha256:")
    else { throw UpdateError.invalidRelease }
    let hash = String(digest.dropFirst(7))
    guard hash.utf8.count == 64,
      hash.utf8.allSatisfy({ (48...57).contains($0) || (97...102).contains($0) })
    else { throw UpdateError.invalidRelease }
    return GitHubUpdate(version: version, asset: url, size: image.size, sha256: hash)
  }

  func verify(_ file: URL) throws {
    // URL resource values can be cached across moves. Inspect the file again before opening it.
    let attributes = try FileManager.default.attributesOfItem(atPath: file.path)
    guard attributes[.type] as? FileAttributeType == .typeRegular,
      (attributes[.size] as? NSNumber)?.int64Value == size
    else { throw UpdateError.integrity }
    let handle = try FileHandle(forReadingFrom: file)
    defer { try? handle.close() }
    var digest = SHA256()
    var total: Int64 = 0
    while let chunk = try handle.read(upToCount: 256 * 1024), !chunk.isEmpty {
      total += Int64(chunk.count)
      guard total <= size else { throw UpdateError.integrity }
      digest.update(data: chunk)
    }
    let actual = digest.finalize().map { String(format: "%02x", $0) }.joined()
    guard total == size, actual == sha256 else { throw UpdateError.integrity }
  }

  func save(_ temporary: URL, to folder: URL) throws -> URL {
    try verify(temporary)
    // Never replace a file in Downloads, even if a different download finishes concurrently.
    let destination = folder.appending(path: "DickTator-\(version).dmg")
    let unique = folder.appending(path: "DickTator-\(version)-\(UUID().uuidString.prefix(8)).dmg")
    let target = FileManager.default.fileExists(atPath: destination.path) ? unique : destination
    try FileManager.default.moveItem(at: temporary, to: target)
    return target
  }
}

enum UpdateState: Equatable, Sendable {
  case checking, current
  case available(GitHubUpdate)
  case downloading(Int)
  case verifying
  case ready(GitHubUpdate, URL)
  case failed(UpdateError)
}

/// One ephemeral session per explicit request. URLSession serializes its delegate callbacks.
final class GitHubTransfer: NSObject, URLSessionDownloadDelegate {
  enum Request: Sendable {
    case check(current: String)
    case download(GitHubUpdate, folder: URL)
    var limit: Int64 {
      switch self {
      case .check: return 1_048_576
      case .download(let update, _): return update.size
      }
    }
    var url: URL {
      switch self {
      case .check: return GitHubUpdate.latest
      case .download(let update, _): return update.asset
      }
    }
    func allows(_ url: URL) -> Bool {
      if url == self.url { return true }
      guard case .download = self, url.scheme == "https", url.port == nil,
        url.user == nil, url.password == nil, let host = url.host
      else { return false }
      return [
        "release-assets.githubusercontent.com", "objects.githubusercontent.com",
        "github-releases.githubusercontent.com",
      ].contains(host)
    }
  }

  private let request: Request
  private let report: @Sendable (UpdateState) -> Void

  init(_ request: Request, report: @escaping @Sendable (UpdateState) -> Void) {
    self.request = request
    self.report = report
  }

  func start() -> URLSessionDownloadTask {
    let config = URLSessionConfiguration.ephemeral
    config.urlCache = nil
    config.httpCookieStorage = nil
    config.urlCredentialStorage = nil
    config.requestCachePolicy = .reloadIgnoringLocalCacheData
    config.timeoutIntervalForRequest = 25
    config.timeoutIntervalForResource = request.url == GitHubUpdate.latest ? 40 : 900
    let session = URLSession(configuration: config, delegate: self, delegateQueue: nil)
    var query = URLRequest(url: request.url)
    query.setValue("DickTator", forHTTPHeaderField: "User-Agent")
    if case .check = request {
      query.setValue("application/vnd.github+json", forHTTPHeaderField: "Accept")
    }
    let task = session.downloadTask(with: query)
    task.resume()
    session.finishTasksAndInvalidate()
    return task
  }

  func urlSession(
    _ session: URLSession, task: URLSessionTask,
    willPerformHTTPRedirection response: HTTPURLResponse,
    newRequest redirect: URLRequest, completionHandler: @escaping (URLRequest?) -> Void
  ) {
    completionHandler(redirect.url.map(request.allows) == true ? redirect : nil)
  }

  func urlSession(
    _ session: URLSession, downloadTask: URLSessionDownloadTask, didWriteData count: Int64,
    totalBytesWritten total: Int64, totalBytesExpectedToWrite expected: Int64
  ) {
    guard total <= request.limit, expected <= request.limit else {
      downloadTask.cancel()
      return
    }
    if case .download = request {
      let percent = Int(total * 100 / request.limit)
      if percent > Int((total - count) * 100 / request.limit) {
        report(.downloading(percent))
      }
    }
  }

  func urlSession(
    _ session: URLSession, downloadTask: URLSessionDownloadTask,
    didFinishDownloadingTo location: URL
  ) {
    guard let response = downloadTask.response as? HTTPURLResponse,
      let source = response.url, request.allows(source)
    else {
      report(.failed(.network))
      return
    }
    guard response.statusCode == 200 else {
      let limited = [403, 429].contains(response.statusCode)
      report(.failed(limited ? .rateLimited : .network))
      return
    }
    do {
      switch request {
      case .check(let current):
        let data = try Data(contentsOf: location, options: .mappedIfSafe)
        guard data.count <= request.limit else { throw UpdateError.invalidRelease }
        let release = try GitHubUpdate.available(in: data, current: current)
        report(release.map(UpdateState.available) ?? .current)
      case .download(let update, let folder):
        report(.verifying)
        let file = try update.save(location, to: folder)
        report(.ready(update, file))
      }
    } catch let error as UpdateError {
      report(.failed(error))
    } catch {
      report(.failed(.storage))
    }
  }

  func urlSession(_ session: URLSession, task: URLSessionTask, didCompleteWithError error: Error?) {
    guard let error else { return }
    let cancelled = (error as? URLError)?.code == .cancelled
    report(.failed(cancelled ? .integrity : .network))
  }
}
