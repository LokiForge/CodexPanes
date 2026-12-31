import CoreGraphics
import Foundation
import SQLite3

// swiftc -parse-as-library macOS/Catalog.swift macOS/PaneLayout.swift macOS/tests/LayoutTests.swift -lsqlite3 -o /tmp/layout-tests
@main
struct LayoutTests {
    enum Failure: Error { case fixture, mismatch(String) }

    static func verify(_ ok: Bool, _ label: String) throws {
        if !ok { throw Failure.mismatch(label) }
    }

    static func testPreferences() throws {
        let fm = FileManager.default
        let home = fm.temporaryDirectory.appendingPathComponent("pane-layout-" + UUID().uuidString)
        try fm.createDirectory(at: home, withIntermediateDirectories: false)
        defer { try? fm.removeItem(at: home) }
        let config = home.appendingPathComponent("config.toml")
        let database = home.appendingPathComponent(".codex-global-state.sqlite")
        func read() -> PaneTheme { PaneTheme.read(environment: ["CODEX_HOME": home.path]) }
        try verify(read() == PaneTheme() && !fm.fileExists(atPath: database.path), "missing preferences")

        var handle: OpaquePointer?
        guard sqlite3_open(database.path, &handle) == SQLITE_OK else { throw Failure.fixture }
        defer { sqlite3_close(handle) }
        func run(_ sql: String) throws {
            guard sqlite3_exec(handle, sql, nil, nil, nil) == SQLITE_OK else { throw Failure.fixture }
        }
        try run("""
            CREATE TABLE settings(scope TEXT, key TEXT, value TEXT);
            INSERT INTO settings VALUES ('global','other-width','400'),
                ('window','sidebar-width','436.75'), ('local','sidebar-width','436.75');
            """)
        try verify(read().sidebarWidth == 436.75, "shared width without config")
        try """
            [desktop]
            appearanceTheme = 'dark'
            sansFontSize = 17.5 # scale both columns
            [desktop.appearanceDarkChromeTheme]
            surface = "#222222"
            ink = "#FcFcFc"
            [desktop.appearanceLightChromeTheme]
            ink = "invalid"
            [other]
            sansFontSize = 11
            """.write(to: config, atomically: true, encoding: .utf8)
        let theme = read()
        try verify(theme.mode == "dark" && theme.scale == 1.25 && theme.sidebarWidth == 436.75,
                   "combined appearance and width")
        try verify(theme.rgb == ["desktop.appearancedarkchrometheme.surface": 0x222222,
                                 "desktop.appearancedarkchrometheme.ink": 0xfcfcfc], "validated colors")
        try run("UPDATE settings SET value='350' WHERE scope='local'")
        try verify(read().sidebarWidth == nil, "conflicting scopes")
        for invalid in ["nan", "159", "1601", "abc"] {
            try run("UPDATE settings SET value='\(invalid)' WHERE key='sidebar-width'")
            try verify(PaneCatalog.sidebarWidth(in: home) == nil, "invalid width \(invalid)")
        }
        for (literal, expected) in [("nan", 14), ("inf", 14), ("2", 11), ("99", 22)] {
            try "desktop.sansFontSize = \(literal)".write(to: config, atomically: true, encoding: .utf8)
            try verify(read().fontSize == CGFloat(expected), "font size \(literal)")
        }
    }

    static func testFrame() throws {
        func layout(_ width: CGFloat, sidebar: CGFloat? = nil, scale: CGFloat = 1) -> PaneLayout {
            PaneLayout.automatic(hostWidth: width, sidebarWidth: sidebar, scale: scale, titleBar: 28)
        }
        try verify(layout(800).width == 312 && layout(1200).width == 360 && layout(2048).width == 440,
                   "fallback tracks host within limits")
        let regular = layout(2048, sidebar: 436.75)
        let large = layout(2048, sidebar: 436.75, scale: 1.25)
        try verify(large.width == 436.75 && large.top > regular.top && large.bottom > regular.bottom,
                   "font scaling preserves native width")
        let host = CGRect(x: -2048, y: 30, width: 2048, height: 1032)
        guard let frame = regular.fitted(to: host, backingScale: 2) else { throw Failure.fixture }
        try verify(frame.minX == host.minX && frame.minY == host.minY + regular.bottom &&
                   frame.maxY == host.maxY - regular.top, "anchoring on a secondary display")
        try verify(frame.width == 436.5 && regular.fitted(to: host, backingScale: 1)?.width == 436,
                   "never round past the sidebar edge")
        let smallest = CGRect(x: 0, y: 0, width: 390, height: regular.top + regular.bottom + 240)
        try verify(regular.fitted(to: smallest, backingScale: 1)?.size == CGSize(width: 210, height: 240),
                   "preserve space for the conversation")
        try verify(regular.fitted(to: smallest.insetBy(dx: 1, dy: 0), backingScale: 1) == nil &&
                   regular.fitted(to: smallest.insetBy(dx: 0, dy: 1), backingScale: 1) == nil &&
                   layout(2048, sidebar: 200).fitted(to: host, backingScale: 2) == nil, "insufficient space")
    }

    static func testNativeViewport() throws {
        // Quartz measures from the top left. AppKit places the panel from the bottom left.
        let window = CGRect(x: -2048, y: 30, width: 2048, height: 1032)
        let viewport = CGRect(x: -2048, y: 160, width: 440, height: 856)
        let host = CGRect(x: -2048, y: 90, width: 2048, height: 1032)
        guard let layout = PaneLayout.native(viewport: viewport, window: window) else {
            throw Failure.mismatch("native sidebar not recognized")
        }
        try verify(layout.top == 130 && layout.bottom == 46 && layout.width == 440, "native sidebar gaps")
        try verify(layout.fitted(to: host, backingScale: 2) == CGRect(x: -2048, y: 136, width: 440, height: 856),
                   "native viewport in AppKit coordinates")

        let shorter = CGRect(x: -2048, y: 190, width: 2048, height: 932)
        try verify(layout.fitted(to: shorter, backingScale: 2) == CGRect(x: -2048, y: 236, width: 440, height: 756),
                   "keep the navigation and account gaps when resizing")
        let changed = CGRect(x: -2048, y: 184, width: 378, height: 832)
        let updated = PaneLayout.native(viewport: changed, window: window)
        try verify(updated?.fitted(to: host, backingScale: 1) == CGRect(x: -2048, y: 136, width: 378, height: 832),
                   "follow a narrower sidebar and taller navigation")

        let chat = viewport.offsetBy(dx: 440, dy: 0)
        for invalid in [window, chat, .zero, viewport.offsetBy(dx: 0, dy: 100)] {
            try verify(PaneLayout.native(viewport: invalid, window: window) == nil, "reject non-sidebar \(invalid)")
        }
    }

    static func testColumns() throws {
        let columns = PaneColumns(width: 440, scale: 1)
        try verify(!columns.narrow && columns.projectWidth(ratio: 0) == 169, "automatic split")
        try verify(columns.projectWidth(ratio: 0.4, offset: -6) == 170, "drag from saved ratio")
        try verify(columns.projectWidth(ratio: 0.1) == 118 && columns.projectWidth(ratio: 0.9) == 231,
                   "both columns retain usable widths")
        try verify(!PaneColumns(width: 327, scale: 1).narrow && PaneColumns(width: 327, scale: 1.25).narrow,
                   "narrow mode respects type size")
        try verify(PaneColumns(width: 1200, scale: 1).projectWidth(ratio: 0) == 230, "wide window split")
    }

    static func main() throws {
        try testPreferences()
        try testFrame()
        try testNativeViewport()
        try testColumns()
        print("Layout fixtures passed.")
    }
}
