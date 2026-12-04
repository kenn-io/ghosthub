import AppKit
import Foundation
import GhosthubTerminalSupport

/// A Command-click on a link in terminal output, before anything opens.
public struct TerminalLinkOpenRequest: Equatable, Sendable {
    /// The matched text or OSC 8 target, exactly as the terminal saw it.
    public var text: String
    public var kind: TerminalLinkKind

    public init(text: String, kind: TerminalLinkKind) {
        self.text = text
        self.kind = kind
    }
}

/// Opens links from surfaces that run on this Mac and have no session
/// handler, such as the application log viewer.
@MainActor
enum LocalTerminalLinkOpener {
    static func open(
        _ request: TerminalLinkOpenRequest,
        workingDirectory: String?,
        opener: (URL) -> Bool
    ) {
        switch TerminalLinkPolicy.decide(
            request.text,
            kind: request.kind,
            host: .local
        ) {
        case let .openExternally(text):
            guard let url = URL(string: text) else { return }
            _ = opener(url)
        case let .preview(target):
            guard target.authority.map(LocalHostNames.contains) ?? true,
                  let path = target.localPaths(
                      home: NSHomeDirectory(),
                      workingDirectory: workingDirectory
                  ).first(where: { FileManager.default.fileExists(atPath: $0) })
            else { return }
            _ = opener(URL(fileURLWithPath: path))
        case .refuse:
            return
        }
    }
}

/// Names this Mac answers to in a `file://host/path` link.
enum LocalHostNames {
    static func contains(_ authority: String) -> Bool {
        var names: Set<String> = [ProcessInfo.processInfo.hostName.lowercased()]
        var buffer = [CChar](repeating: 0, count: 256)
        if gethostname(&buffer, buffer.count) == 0 {
            let bytes = buffer.prefix { $0 != 0 }.map { UInt8(bitPattern: $0) }
            let name = String(decoding: bytes, as: UTF8.self).lowercased()
            names.insert(name)
            if let short = name.split(separator: ".").first {
                names.insert(String(short))
            }
        }
        return names.contains(authority.lowercased())
    }
}

extension TerminalFileTarget {
    /// Absolute candidate paths on this Mac. Relative targets need a
    /// working directory; without one there are no candidates.
    public func localPaths(home: String, workingDirectory: String?) -> [String] {
        let prefix: String
        switch base {
        case .root:
            return candidates
        case .home:
            prefix = home
        case .workingDirectory:
            guard let workingDirectory, workingDirectory.hasPrefix("/") else {
                return []
            }
            prefix = workingDirectory
        }
        let separator = prefix.hasSuffix("/") ? "" : "/"
        return candidates.map { prefix + separator + $0 }
    }
}
