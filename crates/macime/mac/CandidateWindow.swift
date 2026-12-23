import Cocoa

// 候補の一覧。クリックした行は select に渡す
@MainActor
final class CandidateWindow {
    static let shared = CandidateWindow()

    private let panel = NSPanel(contentRect: .zero, styleMask: [.borderless, .nonactivatingPanel], backing: .buffered, defer: true)
    private let list = CandidateList()

    private init() {
        panel.contentView = list
        panel.isOpaque = false
        panel.backgroundColor = .clear
        panel.hasShadow = true
        panel.hidesOnDeactivate = false
        panel.collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary]
    }

    // line は、選んでいる文節がある行（画面の座標）
    func show(_ words: [String], current: Int, at line: NSRect, above level: Int, select: @escaping (Int) -> Void) {
        list.words = words
        list.current = current
        list.select = select
        list.needsDisplay = true
        let size = list.fittingSize
        let screen = NSScreen.screens.first { $0.frame.contains(line.origin) } ?? NSScreen.main
        let area = screen?.visibleFrame ?? .zero
        let x = max(area.minX, min(line.minX, area.maxX - size.width))
        let below = line.minY - size.height - 2
        let y = below >= area.minY ? below : line.maxY + 2
        panel.level = NSWindow.Level(rawValue: max(level + 1, NSWindow.Level.popUpMenu.rawValue))
        panel.setFrame(NSRect(origin: NSPoint(x: x, y: y), size: size), display: true)
        panel.orderFrontRegardless()
    }

    func hide() {
        panel.orderOut(nil)
    }
}

private final class CandidateList: NSView {
    private static let font = NSFont.systemFont(ofSize: 16)
    private static let row: CGFloat = 26
    private static let number: CGFloat = 28 // 番号の幅

    var words: [String] = []
    var current = 0
    var select: (Int) -> Void = { _ in }

    override var isFlipped: Bool { true }

    override var fittingSize: NSSize {
        let width = words.map { ($0 as NSString).size(withAttributes: [.font: Self.font]).width }.max() ?? 0
        return NSSize(width: (width + Self.number + 12).rounded(.up), height: Self.row * CGFloat(words.count))
    }

    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }

    override func mouseDown(with event: NSEvent) {
        let row = Int(convert(event.locationInWindow, from: nil).y / Self.row)
        if words.indices.contains(row) {
            select(row)
        }
    }

    override func draw(_ dirtyRect: NSRect) {
        let shape = NSBezierPath(roundedRect: bounds, xRadius: 6, yRadius: 6)
        shape.addClip()
        NSColor.windowBackgroundColor.setFill()
        bounds.fill()
        for (index, word) in words.enumerated() {
            let row = NSRect(x: 0, y: Self.row * CGFloat(index), width: bounds.width, height: Self.row)
            let selected = index == current
            if selected {
                NSColor.selectedContentBackgroundColor.setFill()
                row.fill()
            }
            let color: NSColor = selected ? .alternateSelectedControlTextColor : .labelColor
            let number: NSColor = selected ? color : .secondaryLabelColor
            ("\(index + 1)" as NSString).draw(at: NSPoint(x: 10, y: row.minY + 3), withAttributes: [.font: Self.font, .foregroundColor: number])
            (word as NSString).draw(at: NSPoint(x: Self.number, y: row.minY + 3), withAttributes: [.font: Self.font, .foregroundColor: color])
        }
    }
}
