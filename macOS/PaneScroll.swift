import AppKit
import SwiftUI

extension View {
    /// Apply to the content inside a vertical ScrollView, after its padding.
    func paneScroller() -> some View {
        background(PaneScrollAnchor().allowsHitTesting(false).accessibilityHidden(true))
    }
}

// Keep AppKit's native hit target, drag tracking, keyboard behavior and fade.
// Only the visible thumb needs to be narrower than the system default.
private final class PaneScroller: NSScroller {
    override class var isCompatibleWithOverlayScrollers: Bool { true }
    override func drawKnobSlot(in slotRect: NSRect, highlight flag: Bool) {}

    override func drawKnob() {
        let knob = rect(for: .knob)
        guard knob.height > 2, knobProportion < 1 else { return }
        let dragging = hitPart == .knob
        let hovering = window.map { bounds.contains(convert($0.mouseLocationOutsideOfEventStream, from: nil)) } ?? false
        let width: CGFloat = dragging || hovering ? 4 : 2.5
        let thumb = NSRect(x: bounds.maxX - width - 1.5, y: knob.minY + 1,
                           width: width, height: knob.height - 2)
        let color: NSColor = knobStyle == .light ? .white : .black
        color.withAlphaComponent(dragging ? 0.5 : hovering ? 0.34 : 0.16).setFill()
        NSBezierPath(roundedRect: thumb, xRadius: width / 2, yRadius: width / 2).fill()
    }
}

private struct PaneScrollAnchor: NSViewRepresentable {
    @Environment(\.colorScheme) private var scheme

    func makeNSView(context: Context) -> Anchor { Anchor() }

    func updateNSView(_ view: Anchor, context: Context) {
        view.style = scheme == .dark ? .light : .dark
        view.scheduleInstall()
    }

    final class Anchor: NSView {
        var style: NSScroller.KnobStyle = .default
        private var pending = false
        private var edge: NSTrackingArea?

        override func hitTest(_ point: NSPoint) -> NSView? { nil }

        override func viewDidMoveToWindow() {
            super.viewDidMoveToWindow()
            scheduleInstall()
        }

        // Wait for SwiftUI to finish attaching and configuring the scroll view.
        func scheduleInstall() {
            guard !pending, window != nil else { return }
            pending = true
            DispatchQueue.main.async { [weak self] in
                guard let self else { return }
                self.pending = false
                guard self.window != nil, let scroll = self.enclosingScrollView else { return }
                if !(scroll.verticalScroller is PaneScroller) {
                    let scroller = PaneScroller(frame: NSRect(x: 0, y: 0, width: 10, height: 100))
                    scroller.controlSize = .small
                    scroll.verticalScroller = scroller
                }
                if scroll.scrollerStyle != .overlay { scroll.scrollerStyle = .overlay }
                if scroll.scrollerKnobStyle != self.style { scroll.scrollerKnobStyle = self.style }
            }
        }

        // A second area at the edge makes a faded thumb easy to find again
        // without requiring a wheel or trackpad gesture first.
        override func updateTrackingAreas() {
            super.updateTrackingAreas()
            let options: NSTrackingArea.Options = [.mouseEnteredAndExited, .activeAlways]
            if edge == nil {
                addTrackingArea(NSTrackingArea(rect: .zero, options: options.union(.inVisibleRect),
                                               owner: self, userInfo: nil))
            }
            let strip = NSRect(x: bounds.maxX - 10, y: bounds.minY, width: 10, height: bounds.height)
            guard edge?.rect != strip else { return }
            if let edge { removeTrackingArea(edge) }
            let tracking = NSTrackingArea(rect: strip, options: options, owner: self, userInfo: nil)
            addTrackingArea(tracking)
            edge = tracking
        }

        override func mouseEntered(with event: NSEvent) {
            enclosingScrollView?.flashScrollers()
        }
    }
}
