import ApplicationServices
import Foundation

// Match only the desktop client's left navigation viewport. Read element
// geometry and structural metadata, never session titles or control values.
actor NativeSidebar {
    enum Reading: Equatable, Sendable {
        case measured(PaneLayout)
        case hidden
        case unavailable
        case needsAccess
    }

    private var pid: pid_t?
    private var cachedWindow: AXUIElement?
    private var cachedScroll: AXUIElement?
    private var expires = Date.distantPast

    func read(pid: pid_t, window target: CGRect) -> Reading {
        guard AXIsProcessTrusted() else { return .needsAccess }
        if self.pid == pid, Date() < expires, let window = cachedWindow, let scroll = cachedScroll,
           let frame = bounds(window), sameWindow(frame, target),
           let area = bounds(scroll), let layout = PaneLayout.native(viewport: area, window: frame) {
            return .measured(layout)
        }
        self.pid = pid
        cachedWindow = nil
        cachedScroll = nil
        let app = AXUIElementCreateApplication(pid)
        AXUIElementSetMessagingTimeout(app, 0.12)
        guard let windows = value(app, kAXWindowsAttribute) as? [AXUIElement],
              let window = windows.first(where: { bounds($0).map { sameWindow($0, target) } ?? false }),
              let frame = bounds(window) else { return .unavailable }

        // Web-based clients expose the overflow container as an AXGroup
        // inside a navigation landmark, not the window-sized AXScrollArea.
        var remaining = 80
        var mainAtLeftEdge = false
        func find(_ node: AXUIElement, level: Int, inNavigation: Bool) -> AXUIElement? {
            guard level < 28, remaining > 0 else { return nil }
            remaining -= 1
            guard let box = bounds(node), box.height > 80, box.width >= 150,
                  abs(box.minX - frame.minX) < 12 else { return nil }
            let sub = value(node, kAXSubroleAttribute) as? String
            if sub == "AXLandmarkMain" {
                mainAtLeftEdge = true
                return nil
            }
            if sub == "AXLandmarkBanner" || sub == "AXEmptyGroup" { return nil }
            let navigation = inNavigation || sub == "AXLandmarkNavigation"
            if box.width < frame.width, box.minY > frame.minY {
                let classes = value(node, "AXDOMClassList") as? [String] ?? []
                let scrollable = classes.contains("overflow-y-auto") || classes.contains("overflow-y-scroll")
                let sidebar = navigation || classes.contains { $0.contains("--sidebar-footer-height") }
                if sidebar && (scrollable || value(node, kAXRoleAttribute) as? String == kAXScrollAreaRole),
                   PaneLayout.native(viewport: box, window: frame) != nil { return node }
            }
            guard let children = value(node, kAXChildrenAttribute) as? [AXUIElement] else { return nil }
            for child in children.prefix(16) {
                if let match = find(child, level: level + 1, inNavigation: navigation) { return match }
            }
            return nil
        }
        guard let scroll = find(window, level: 0, inNavigation: false),
              let area = bounds(scroll), let layout = PaneLayout.native(viewport: area, window: frame) else {
            return mainAtLeftEdge ? .hidden : .unavailable
        }
        cachedWindow = window
        cachedScroll = scroll
        expires = Date().addingTimeInterval(4)
        return .measured(layout)
    }

    private func sameWindow(_ a: CGRect, _ b: CGRect) -> Bool {
        abs(a.minX - b.minX) <= 1 && abs(a.minY - b.minY) <= 1 &&
        abs(a.width - b.width) <= 1 && abs(a.height - b.height) <= 1
    }

    private func value(_ element: AXUIElement, _ attribute: String) -> CFTypeRef? {
        var result: CFTypeRef?
        guard AXUIElementCopyAttributeValue(element, attribute as CFString, &result) == .success
        else { return nil }
        return result
    }

    private func bounds(_ element: AXUIElement) -> CGRect? {
        guard let raw = value(element, "AXFrame"), CFGetTypeID(raw) == AXValueGetTypeID() else { return nil }
        var frame = CGRect.zero
        guard AXValueGetValue(raw as! AXValue, .cgRect, &frame) else { return nil }
        return frame
    }
}
