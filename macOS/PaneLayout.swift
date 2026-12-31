import CoreGraphics
import Foundation

// All dimensions are logical points. AppKit converts them to the screen's
// backing pixels. Size the two columns within the sidebar, never the display.
struct PaneLayout: Equatable, Sendable {
    var width: CGFloat
    var top: CGFloat
    var bottom: CGFloat

    private(set) var measured = false

    // AX and Quartz both use top-left coordinates. Retain margins so that
    // a moving/resizing window can be followed between two AX samples.
    static func native(viewport: CGRect, window: CGRect) -> Self? {
        guard !viewport.isEmpty, !window.isEmpty, viewport.width.isFinite, viewport.height.isFinite,
              abs(viewport.minX - window.minX) <= 1,
              viewport.width < window.width, viewport.maxX <= window.maxX,
              viewport.minY > window.minY, viewport.maxY <= window.maxY else { return nil }
        return Self(width: viewport.width, top: viewport.minY - window.minY,
                    bottom: window.maxY - viewport.maxY, measured: true)
    }

    static func automatic(hostWidth: CGFloat, sidebarWidth: CGFloat?, scale: CGFloat,
                          titleBar: CGFloat) -> Self {
        // Older clients don't persist a width. Keep room for the conversation
        // and limit the fallback to a comfortable reading width on wide screens.
        let fallback = min(max(hostWidth * 0.30, 312 * scale), 440 * scale)
        // Fallback when AX access is unavailable. The first scrollable
        // action (More) belongs inside the pane, below the New chat row.
        let toolbar = titleBar + 14 * scale
        return Self(width: sidebarWidth ?? fallback, top: (toolbar + 84 * scale).rounded(),
                    bottom: (46 * scale).rounded())
    }

    func fitted(to host: CGRect, backingScale: CGFloat) -> CGRect? {
        let available = measured ? host.width : host.width - 180
        guard available >= 210, host.height - top - bottom >= (measured ? 128 : 240) else { return nil }
        let w = min(width, available)
        guard w >= 210 else { return nil }
        // Leave the native sidebar resize handle at the right boundary.
        let aligned = floor(w * backingScale) / backingScale
        return CGRect(x: host.minX, y: host.minY + bottom, width: aligned,
                      height: host.height - top - bottom)
    }
}

struct PaneColumns {
    let total: CGFloat
    let scale: CGFloat
    let minimum: CGFloat
    let maximum: CGFloat

    init(width: CGFloat, scale: CGFloat) {
        total = width
        self.scale = scale
        minimum = 118 * scale
        maximum = min(480 * scale, width - 209 * scale)
    }

    var narrow: Bool { maximum < minimum }
    func projectWidth(ratio: Double, offset: CGFloat = 0) -> CGFloat {
        let base = ratio > 0 ? total * ratio : min(total * 0.385, 230 * scale)
        return min(maximum, max(minimum, base.rounded() + offset))
    }
}

// Keep Codex's appearance hints separate from the panel's local preferences.
struct PaneTheme: Equatable, Sendable {
    var mode = "system"
    var sidebarWidth: CGFloat?
    var fontSize: CGFloat = 14
    var scale: CGFloat { fontSize / 14 }
    var rgb: [String: Int] = [:]

    static func read(environment: [String: String] = ProcessInfo.processInfo.environment) -> Self {
        let configuredHome = environment["CODEX_HOME"] ?? ""
        let home = configuredHome.isEmpty
            ? FileManager.default.homeDirectoryForCurrentUser.appendingPathComponent(".codex")
            : URL(fileURLWithPath: configuredHome, isDirectory: true)
        let file = home.appendingPathComponent("config.toml")
        var result = Self(sidebarWidth: PaneCatalog.sidebarWidth(in: home))
        guard let info = try? file.resourceValues(forKeys: [.fileSizeKey, .isRegularFileKey]),
              info.isRegularFile == true, let bytes = info.fileSize, bytes < 8_388_608,
              let source = try? String(contentsOf: file, encoding: .utf8) else { return result }
        var prefix = ""
        for part in source.split(whereSeparator: \.isNewline) {
            guard part.utf8.count <= 256 else { continue }
            let line = part.trimmingCharacters(in: .whitespaces)
            if line.hasPrefix("[") {
                prefix = line.dropFirst().prefix { $0 != "]" }
                    .filter { !$0.isWhitespace && $0 != "\"" && $0 != "'" }.lowercased() + "."
                continue
            }
            guard (prefix.isEmpty || prefix.hasPrefix("desktop.")), let split = line.firstIndex(of: "=") else { continue }
            let key = prefix + line[..<split].trimmingCharacters(in: .whitespaces).lowercased()
            if key == "desktop.sansfontsize" {
                let literal = line[line.index(after: split)...].prefix { $0 != "#" }
                if let size = Double(literal.trimmingCharacters(in: .whitespaces)), size.isFinite {
                    result.fontSize = min(22, max(11, size))
                }
                continue
            }
            guard key == "desktop.appearancetheme" || key.hasPrefix("desktop.appearancedarkchrometheme.")
                    || key.hasPrefix("desktop.appearancelightchrometheme.") else { continue }
            let rhs = line[line.index(after: split)...].trimmingCharacters(in: .whitespaces)
            guard let quote = rhs.first, quote == "\"" || quote == "'",
                  let end = rhs.dropFirst().firstIndex(of: quote) else { continue }
            let value = rhs[rhs.index(after: rhs.startIndex)..<end].lowercased()
            if key == "desktop.appearancetheme", ["system", "light", "dark"].contains(value) {
                result.mode = value
            } else if (key.hasSuffix(".surface") || key.hasSuffix(".ink")), value.count == 7,
                      value.first == "#", let color = Int(value.dropFirst(), radix: 16) {
                result.rgb[key] = color
            }
        }
        return result
    }
}
