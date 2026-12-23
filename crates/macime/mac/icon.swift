// 入力メニューのアイコンを作る
//   swift icon.swift <字> <出力.tiff>
import Cocoa

let text = CommandLine.arguments[1] as NSString
let bitmap = NSBitmapImageRep(
    bitmapDataPlanes: nil, pixelsWide: 32, pixelsHigh: 32, bitsPerSample: 8, samplesPerPixel: 4,
    hasAlpha: true, isPlanar: false, colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0)!
bitmap.size = NSSize(width: 16, height: 16)
NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: bitmap)
let attributes: [NSAttributedString.Key: Any] = [.font: NSFont.systemFont(ofSize: 14, weight: .medium), .foregroundColor: NSColor.black]
let size = text.size(withAttributes: attributes)
text.draw(at: NSPoint(x: (16 - size.width) / 2, y: (16 - size.height) / 2), withAttributes: attributes)
NSGraphicsContext.current?.flushGraphics()
try bitmap.tiffRepresentation!.write(to: URL(fileURLWithPath: CommandLine.arguments[2]))
