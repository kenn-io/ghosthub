import Darwin
import Foundation
import GhosthubWorkspace

/// Private copies of files shown in preview windows. Each preview gets its
/// own folder, which the window deletes when it closes.
struct TerminalPreviewCache: Sendable {
    let root: URL
    /// Folders older than this are left over from an earlier run.
    static let staleAge: TimeInterval = 24 * 60 * 60

    init(root: URL = StateHome.resolved().appendingPathComponent("previews", isDirectory: true)) {
        self.root = root
    }

    struct Entry: Sendable {
        let folder: URL
        let download: URL
    }

    struct CacheError: Error, LocalizedError {
        var message: String
        var errorDescription: String? { message }
    }

    /// Creates a new folder and an empty file only this account can read.
    func makeEntry() throws -> (Entry, FileHandle) {
        try FileManager.default.createDirectory(
            at: root,
            withIntermediateDirectories: true,
            attributes: [.posixPermissions: 0o700]
        )
        let folder = root.appendingPathComponent(UUID().uuidString, isDirectory: true)
        guard mkdir(folder.path, 0o700) == 0 else {
            throw CacheError(message: String(cString: strerror(errno)))
        }
        let download = folder.appendingPathComponent("download")
        let descriptor = open(
            download.path,
            O_WRONLY | O_CREAT | O_EXCL | O_NOFOLLOW | O_CLOEXEC,
            0o600
        )
        guard descriptor >= 0 else {
            let message = String(cString: strerror(errno))
            try? FileManager.default.removeItem(at: folder)
            throw CacheError(message: message)
        }
        return (
            Entry(folder: folder, download: download),
            FileHandle(fileDescriptor: descriptor, closeOnDealloc: true)
        )
    }

    /// Names the finished copy after the original's extension so Quick Look
    /// picks the right viewer, and marks it as downloaded from elsewhere.
    func finish(_ entry: Entry, originalName: String) throws -> URL {
        var url = entry.folder.appendingPathComponent("preview")
        if let ext = Self.safeExtension(of: originalName) {
            url.appendPathExtension(ext)
        }
        guard rename(entry.download.path, url.path) == 0 else {
            throw CacheError(message: String(cString: strerror(errno)))
        }
        try Self.quarantine(url)
        return url
    }

    func remove(_ entry: Entry) {
        try? FileManager.default.removeItem(at: entry.folder)
    }

    /// Deletes folders an earlier run left behind.
    func sweep(now: Date = Date()) {
        let folders = (try? FileManager.default.contentsOfDirectory(
            at: root,
            includingPropertiesForKeys: [.contentModificationDateKey],
            options: [.skipsHiddenFiles]
        )) ?? []
        for folder in folders {
            let modified = (try? folder.resourceValues(
                forKeys: [.contentModificationDateKey]
            ))?.contentModificationDate ?? .distantPast
            if now.timeIntervalSince(modified) > Self.staleAge {
                try? FileManager.default.removeItem(at: folder)
            }
        }
    }

    static func safeExtension(of name: String) -> String? {
        let base = name.split(separator: "/").last.map(String.init) ?? name
        guard let dot = base.lastIndex(of: "."), dot != base.startIndex else { return nil }
        let ext = base[base.index(after: dot)...]
        guard (1 ... 16).contains(ext.count),
              ext.unicodeScalars
              .allSatisfy({ $0.isASCII && CharacterSet.alphanumerics.contains($0) })
        else { return nil }
        return String(ext)
    }

    static let quarantineAttribute = "com.apple.quarantine"

    /// Gatekeeper treats a quarantined file as downloaded, so opening it with
    /// another app later warns about anything executable.
    static func quarantine(_ url: URL, now: Date = Date()) throws {
        let value = String(format: "0081;%08x;Ghosthub;", Int(now.timeIntervalSince1970))
        let bytes = Array(value.utf8)
        let status = bytes.withUnsafeBytes { buffer in
            setxattr(
                url.path,
                quarantineAttribute,
                buffer.baseAddress,
                buffer.count,
                0,
                XATTR_NOFOLLOW
            )
        }
        guard status == 0 else {
            throw CacheError(message: "could not mark the copy as downloaded")
        }
        let length = getxattr(url.path, quarantineAttribute, nil, 0, 0, XATTR_NOFOLLOW)
        guard length == bytes.count else {
            throw CacheError(message: "could not mark the copy as downloaded")
        }
    }
}
