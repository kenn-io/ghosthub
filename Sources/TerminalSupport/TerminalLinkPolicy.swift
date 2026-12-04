import Foundation

/// Where a clicked link came from. Both kinds carry text that terminal output
/// controls, so neither can be trusted to name a safe local target.
public enum TerminalLinkKind: String, Sendable {
    /// Text the terminal's link matcher found in output.
    case unknown
    /// The target of an OSC 8 hyperlink.
    case osc8
}

/// The host a session runs on, as far as link handling cares.
public enum TerminalLinkHost: String, Sendable {
    case local
    case remote
    /// A host that cannot serve file previews, such as native Windows.
    case remoteNoFiles = "remote-no-files"
}

/// A file on the session's host that a link names.
public struct TerminalFileTarget: Equatable, Sendable {
    public enum Base: String, Sendable {
        /// Candidates are absolute paths.
        case root
        /// Candidates are relative to the target account's home directory.
        case home
        /// Candidates are relative to the session's current directory.
        case workingDirectory = "working-directory"
    }

    public var base: Base
    /// Paths to try in order; the first regular file wins.
    public var candidates: [String]
    /// A `file:` URI authority that must name the target host, lowercased.
    public var authority: String?

    public init(base: Base, candidates: [String], authority: String? = nil) {
        self.base = base
        self.candidates = candidates
        self.authority = authority
    }

    /// The path as the user saw it, for titles and messages.
    public var displayPath: String {
        let path = candidates.first ?? ""
        switch base {
        case .root, .workingDirectory: return path
        case .home: return "~/" + path
        }
    }
}

public enum TerminalLinkDecision: Equatable, Sendable {
    case openExternally(String)
    case preview(TerminalFileTarget)
    case refuse(Refusal)

    public enum Refusal: String, Sendable {
        /// The scheme may not be opened from this session's host.
        case scheme
        /// The host cannot serve file previews.
        case host
        /// The link is malformed or ambiguous.
        case invalid
    }
}

/// Decides what a click on a terminal link does. Shared with the Rust port
/// through `contracts/links/open-target-v1.json`.
public enum TerminalLinkPolicy {
    public static let maximumInputBytes = 4096

    /// Schemes the terminal's link matcher recognizes in plain output.
    static let matchedSchemes: Set<String> = [
        "http", "https", "mailto", "ftp", "file", "ssh", "git", "tel",
        "magnet", "ipfs", "ipns", "gemini", "gopher", "news",
    ]

    /// Schemes a remote session may open on this computer.
    static let remoteExternalSchemes: Set<String> = ["http", "https", "mailto"]

    public static func decide(
        _ input: String,
        kind: TerminalLinkKind,
        host: TerminalLinkHost
    ) -> TerminalLinkDecision {
        guard !input.isEmpty,
              input.utf8.count <= maximumInputBytes,
              !containsControlCharacter(input)
        else { return .refuse(.invalid) }

        let scheme = scheme(of: input)
        switch kind {
        case .osc8:
            guard let scheme else { return .refuse(.invalid) }
            return decideURL(input, scheme: scheme, host: host)
        case .unknown:
            if let scheme, matchedSchemes.contains(scheme) {
                return decideURL(input, scheme: scheme, host: host)
            }
            return decidePath(input, host: host)
        }
    }

    private static func decideURL(
        _ input: String,
        scheme: String,
        host: TerminalLinkHost
    ) -> TerminalLinkDecision {
        if scheme == "file" {
            return decideFileURI(input, host: host)
        }
        if scheme == "http" || scheme == "https" {
            let rest = input.dropFirst(scheme.count + 1)
            guard rest.hasPrefix("//"), rest.count > 2 else {
                return .refuse(.invalid)
            }
        }
        switch host {
        case .local:
            return .openExternally(input)
        case .remote, .remoteNoFiles:
            return remoteExternalSchemes.contains(scheme)
                ? .openExternally(input)
                : .refuse(.scheme)
        }
    }

    private static func decideFileURI(
        _ input: String,
        host: TerminalLinkHost
    ) -> TerminalLinkDecision {
        let rest = String(input.dropFirst("file:".count))
        guard !rest.contains("?"), !rest.contains("#") else {
            return .refuse(.invalid)
        }
        var authority: String?
        let encodedPath: Substring
        if rest.hasPrefix("//") {
            let afterSlashes = rest.dropFirst(2)
            guard let slash = afterSlashes.firstIndex(of: "/") else {
                return .refuse(.invalid)
            }
            let name = afterSlashes[..<slash].lowercased()
            authority = name.isEmpty || name == "localhost" ? nil : name
            encodedPath = afterSlashes[slash...]
        } else if rest.hasPrefix("/") {
            encodedPath = rest[...]
        } else {
            return .refuse(.invalid)
        }
        guard let path = percentDecoded(encodedPath),
              !path.isEmpty,
              !containsControlCharacter(path)
        else { return .refuse(.invalid) }
        guard host != .remoteNoFiles else { return .refuse(.host) }
        return .preview(TerminalFileTarget(
            base: .root,
            candidates: [path],
            authority: authority
        ))
    }

    private static func decidePath(
        _ input: String,
        host: TerminalLinkHost
    ) -> TerminalLinkDecision {
        guard host != .remoteNoFiles else { return .refuse(.host) }
        let base: TerminalFileTarget.Base
        let path: String
        if input.hasPrefix("~/") {
            base = .home
            path = String(input.dropFirst(2))
        } else if input.hasPrefix("$HOME/") {
            base = .home
            path = String(input.dropFirst("$HOME/".count))
        } else if input.hasPrefix("$") || input.hasPrefix("~") {
            return .refuse(.invalid)
        } else if input.hasPrefix("/") {
            base = .root
            path = input
        } else {
            base = .workingDirectory
            path = input
        }
        guard !path.isEmpty else { return .refuse(.invalid) }
        return .preview(TerminalFileTarget(
            base: base,
            candidates: withoutLocationSuffixes(path)
        ))
    }

    /// `a.swift:12:3` also tries `a.swift:12` and `a.swift`, in that order.
    static func withoutLocationSuffixes(_ path: String) -> [String] {
        var candidates = [path]
        var current = Substring(path)
        for _ in 0 ..< 2 {
            guard let colon = current.lastIndex(of: ":") else { break }
            let digits = current[current.index(after: colon)...]
            let stem = current[..<colon]
            guard !digits.isEmpty,
                  digits.allSatisfy({ $0.isASCII && $0.isNumber }),
                  !stem.isEmpty, stem != "/"
            else { break }
            candidates.append(String(stem))
            current = stem
        }
        return candidates
    }

    /// The lowercased scheme, when the input starts with one.
    static func scheme(of input: String) -> String? {
        guard let colon = input.firstIndex(of: ":") else { return nil }
        let candidate = input[..<colon]
        guard let first = candidate.first,
              first.isASCII, first.isLetter,
              candidate.allSatisfy({ character in
                  character.isASCII && (character.isLetter
                      || character.isNumber || "+-.".contains(character))
              })
        else { return nil }
        return candidate.lowercased()
    }

    private static func containsControlCharacter(_ text: String) -> Bool {
        text.unicodeScalars.contains { scalar in
            scalar.value < 0x20 || (0x7F ... 0x9F).contains(scalar.value)
        }
    }

    private static func percentDecoded(_ text: Substring) -> String? {
        var bytes: [UInt8] = []
        var iterator = text.utf8.makeIterator()
        while let byte = iterator.next() {
            guard byte == UInt8(ascii: "%") else {
                bytes.append(byte)
                continue
            }
            guard let high = iterator.next().flatMap(hexValue),
                  let low = iterator.next().flatMap(hexValue)
            else { return nil }
            bytes.append(high << 4 | low)
        }
        guard !bytes.contains(0) else { return nil }
        return String(bytes: bytes, encoding: .utf8)
    }

    private static func hexValue(_ byte: UInt8) -> UInt8? {
        switch byte {
        case UInt8(ascii: "0") ... UInt8(ascii: "9"): byte - UInt8(ascii: "0")
        case UInt8(ascii: "a") ... UInt8(ascii: "f"): byte - UInt8(ascii: "a") + 10
        case UInt8(ascii: "A") ... UInt8(ascii: "F"): byte - UInt8(ascii: "A") + 10
        default: nil
        }
    }
}
