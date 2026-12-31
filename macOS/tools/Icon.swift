import AppKit

// Draw the same split-panel motif as the floating edge button at each scale.
let directory = URL(fileURLWithPath: CommandLine.arguments[1], isDirectory: true)
try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
for base in [16, 32, 128, 256, 512] {
    for retina in [false, true] {
        let pixels = retina ? base * 2 : base
        let bitmap = NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: pixels, pixelsHigh: pixels,
            bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true, isPlanar: false,
            colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0)!
        let context = NSGraphicsContext(bitmapImageRep: bitmap)!
        NSGraphicsContext.saveGraphicsState()
        NSGraphicsContext.current = context
        let scale = CGFloat(pixels) / 128.0
        context.cgContext.scaleBy(x: scale, y: scale)
        let blue = NSColor(srgbRed: 0.15, green: 0.48, blue: 1, alpha: 1)
        let indigo = NSColor(srgbRed: 0.16, green: 0.21, blue: 0.76, alpha: 1)
        let tile = NSBezierPath(roundedRect: NSRect(x: 10, y: 10, width: 108, height: 108), xRadius: 25, yRadius: 25)
        NSGradient(starting: indigo, ending: blue)!.draw(in: tile, angle: 66)
        NSColor.white.setStroke()
        let outline = NSBezierPath(roundedRect: NSRect(x: 29, y: 35, width: 70, height: 58), xRadius: 9, yRadius: 9)
        outline.move(to: NSPoint(x: 53, y: 35))
        outline.line(to: NSPoint(x: 53, y: 93))
        outline.move(to: NSPoint(x: 71, y: 74))
        outline.line(to: NSPoint(x: 81, y: 64))
        outline.line(to: NSPoint(x: 71, y: 54))
        outline.lineWidth = 6.5
        outline.lineCapStyle = .round
        outline.lineJoinStyle = .round
        outline.stroke()
        NSGraphicsContext.restoreGraphicsState()
        let suffix = retina ? "@2x" : ""
        let name = "icon_\(base)x\(base)\(suffix).png"
        try bitmap.representation(using: .png, properties: [:])!.write(to: directory.appendingPathComponent(name))
    }
}
