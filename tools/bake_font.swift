// TTF を、Kingy が貼るだけで描けるビットマップ（font<サイズ>.bin）にする
//
//   swiftc -O tools/bake_font.swift -o build/bake_font
//   build/bake_font <出力フォルダ> <サイズ（16,24 など）> <フォント名かパス> [半角用のフォント名かパス]
//
// 既定のフォント（assets/fonts/）を作り直すとき
//   build/bake_font assets/fonts 16,18,24 tools/fonts/NotoSansJP.ttf tools/fonts/NotoSansMono.ttf
//
// ファイルの形（すべてリトルエンディアン）
//   0   "KFB1"
//   4   u16 サイズ(px)
//   6   u16 ページ数
//   8   u16 × 256   コードポイントの上位8bit → ページ番号（なければ 0xFFFF）
//   520 ページ × ページ数（u32 × 256）  下位8bit → 字の位置（0 ならなし）。bit31 が 1 なら全角
//   以降 字のデータ。1画素1bit、1行は (幅 + 7) / 8 バイトで、左の画素が上位。幅は半角が px/2、全角が px、高さは px

import Foundation
import CoreText
import CoreGraphics
import ImageIO
import UniformTypeIdentifiers

let args = CommandLine.arguments
guard args.count >= 4 else {
    FileHandle.standardError.write("usage: bake_font <out dir> <sizes> <font> [latin font]\n".data(using: .utf8)!)
    exit(1)
}
let outDir = args[1]
let sizes = args[2].split(separator: ",").compactMap { Int($0) }
let cjkSpec = args[3]
let latinSpec = args.count > 4 ? args[4] : nil

func makeFont(_ spec: String, _ size: CGFloat) -> CTFont {
    if FileManager.default.fileExists(atPath: spec) {
        let url = URL(fileURLWithPath: spec) as CFURL
        guard let descriptors = CTFontManagerCreateFontDescriptorsFromURL(url) as? [CTFontDescriptor],
              let descriptor = descriptors.first else {
            fatalError("cannot read \(spec)")
        }
        // 可変フォントは、標準の太さ（400）にする（何もしないと一番細い太さになる）
        let wght = 0x7767_6874 as NSNumber // 'wght'
        let regular = CTFontDescriptorCreateCopyWithVariation(descriptor, wght, 400)
        return CTFontCreateWithFontDescriptor(regular, size, nil)
    }
    return CTFontCreateWithName(spec as CFString, size, nil)
}

func hasGlyph(_ font: CTFont, _ cp: UInt32) -> Bool {
    var ch = UniChar(cp)
    var g = CGGlyph(0)
    return CTFontGetGlyphsForCharacters(font, &ch, &g, 1) && g != 0
}

// 焼く文字：ASCII、JIS X 0208（記号・かな・漢字 約7000字）、半角カナ、全角英数
func characters() -> [UInt32] {
    var set = Set<UInt32>(0x20...0x7E)
    for lead in 0xA1...0xF4 {
        for trail in 0xA1...0xFE {
            let data = Data([UInt8(lead), UInt8(trail)])
            if let s = String(data: data, encoding: .japaneseEUC), s.unicodeScalars.count == 1 {
                let u = s.unicodeScalars.first!.value
                if u <= 0xFFFF { set.insert(u) }
            }
        }
    }
    for u in 0x3000...0x30FF { set.insert(UInt32(u)) }
    for u in 0xFF01...0xFF5E { set.insert(UInt32(u)) }
    for u in 0xFF61...0xFF9F { set.insert(UInt32(u)) }
    for u in 0xFFE0...0xFFE5 { set.insert(UInt32(u)) }
    return set.sorted()
}

func isHalf(_ cp: UInt32) -> Bool {
    (0x20...0x7E).contains(cp) || (0xFF61...0xFF9F).contains(cp)
}

let threshold = 112 // 濃さ（0〜255）がこれ以上の画素に色を置く

struct Glyph {
    let full: Bool
    let bytes: [UInt8]
}

func bake(px: Int) -> [UInt32: Glyph] {
    let cjk = makeFont(cjkSpec, CGFloat(px))
    guard hasGlyph(cjk, 0x3042) else { fatalError("\(cjkSpec) に「あ」がありません（フォント名を確かめてください）") }
    let half = px / 2
    var latin = latinSpec.map { makeFont($0, CGFloat(px)) } ?? cjk
    // 半角用のフォントは、「0」の幅がちょうど半角になる大きさにする
    var zero = CGGlyph(0)
    var zeroChar = UniChar(0x30)
    CTFontGetGlyphsForCharacters(latin, &zeroChar, &zero, 1)
    var advance = CGSize.zero
    CTFontGetAdvancesForGlyphs(latin, .horizontal, &zero, &advance, 1)
    if latinSpec != nil && advance.width > 0 {
        latin = makeFont(latinSpec!, CGFloat(px) * CGFloat(half) / advance.width)
    }

    // 半角と全角で同じベースラインを使う（違うと、混ぜたときに字の高さがそろわない）
    // 両方の字の上端と下端（g や p の下も含む）を測り、その範囲がマスの真ん中に来るように置く
    func ink(_ font: CTFont, _ sample: String) -> (top: CGFloat, bottom: CGFloat) {
        var top: CGFloat = 0, bottom: CGFloat = 0
        for cp in sample.unicodeScalars {
            var ch = UniChar(cp.value), g = CGGlyph(0), bounds = CGRect.zero
            guard CTFontGetGlyphsForCharacters(font, &ch, &g, 1) else { continue }
            CTFontGetBoundingRectsForGlyphs(font, .horizontal, &g, &bounds, 1)
            top = max(top, bounds.maxY)
            bottom = min(bottom, bounds.minY)
        }
        return (top, bottom)
    }
    let wide = ink(cjk, "あ漢国鬱響永「」")
    let narrow = ink(latin, "Hbdfhklt|gjpqy,;()[]{}_")
    let top = max(wide.top, narrow.top), bottom = min(wide.bottom, narrow.bottom)
    let baseline = ((CGFloat(px) - (top - bottom)) / 2 - bottom).rounded()

    var result = [UInt32: Glyph]()
    for cp in characters() {
        let full = !isHalf(cp)
        let font = (0x20...0x7E).contains(cp) ? latin : cjk
        guard hasGlyph(font, cp) else { continue }
        let w = full ? px : half
        if let bytes = render(cp, font, w, px, baseline) {
            result[cp] = Glyph(full: full, bytes: bytes)
        }
    }
    return result
}

func render(_ cp: UInt32, _ font: CTFont, _ w: Int, _ h: Int, _ baseline: CGFloat) -> [UInt8]? {
    var ch = UniChar(cp)
    var g = CGGlyph(0)
    CTFontGetGlyphsForCharacters(font, &ch, &g, 1)
    var advance = CGSize.zero
    CTFontGetAdvancesForGlyphs(font, .horizontal, &g, &advance, 1)
    var bounds = CGRect.zero
    CTFontGetBoundingRectsForGlyphs(font, .horizontal, &g, &bounds, 1)

    let space = CGColorSpaceCreateDeviceGray()
    guard let ctx = CGContext(data: nil, width: w, height: h, bitsPerComponent: 8, bytesPerRow: w,
                              space: space, bitmapInfo: CGImageAlphaInfo.none.rawValue) else { return nil }
    ctx.setFillColor(gray: 0, alpha: 1)
    ctx.fill(CGRect(x: 0, y: 0, width: w, height: h))
    ctx.setFillColor(gray: 1, alpha: 1)
    ctx.setShouldAntialias(true)
    ctx.setShouldSmoothFonts(false)

    // 幅に収まらないものは横に縮める。字の幅の中で、字送り（advance）の真ん中に置く
    let wide = max(bounds.width, advance.width)
    let sx = wide > CGFloat(w) ? CGFloat(w) / wide : 1
    let x = (CGFloat(w) - advance.width * sx) / 2
    ctx.translateBy(x: x, y: baseline)
    ctx.scaleBy(x: sx, y: 1)
    var position = CGPoint.zero
    CTFontDrawGlyphs(font, &g, &position, 1, ctx)

    guard let data = ctx.data else { return nil }
    let pixels = data.assumingMemoryBound(to: UInt8.self)
    let stride = (w + 7) / 8
    var bytes = [UInt8](repeating: 0, count: stride * h)
    for y in 0..<h {
        for x in 0..<w where Int(pixels[y * w + x]) >= threshold {
            bytes[y * stride + x / 8] |= 0x80 >> UInt8(x % 8)
        }
    }
    return bytes
}

func encode(px: Int, glyphs: [UInt32: Glyph]) -> [UInt8] {
    var root = [UInt16](repeating: 0xFFFF, count: 256)
    var pageCount = 0
    for cp in glyphs.keys.sorted() where root[Int(cp >> 8)] == 0xFFFF {
        root[Int(cp >> 8)] = UInt16(pageCount)
        pageCount += 1
    }
    var pages = [UInt32](repeating: 0, count: pageCount * 256)
    var data = [UInt8]()
    let dataStart = 8 + 512 + pageCount * 1024
    for cp in glyphs.keys.sorted() {
        let glyph = glyphs[cp]!
        let offset = UInt32(dataStart + data.count)
        pages[Int(root[Int(cp >> 8)]) * 256 + Int(cp & 0xFF)] = offset | (glyph.full ? 0x8000_0000 : 0)
        data += glyph.bytes
    }

    var out = [UInt8]("KFB1".utf8)
    func put16(_ v: UInt16) { out += [UInt8(v & 0xFF), UInt8(v >> 8)] }
    func put32(_ v: UInt32) { out += (0..<4).map { UInt8((v >> (8 * UInt32($0))) & 0xFF) } }
    put16(UInt16(px))
    put16(UInt16(pageCount))
    root.forEach(put16)
    pages.forEach(put32)
    return out + data
}

// 焼いた字を、OS と同じ重ね方で並べた確認用の画像
func preview(_ all: [(Int, [UInt32: Glyph])], to path: String) {
    let text = "こんにちは、世界！ Hello, World! 漢字かなカナｶﾅ 0123456789 鬱響"
    let width = 900, height = all.reduce(0) { $0 + $1.0 + 8 } + 8
    var canvas = [UInt32](repeating: 0x0010_2040, count: width * height)
    var top = 8
    for (px, glyphs) in all {
        var left = 8
        for scalar in text.unicodeScalars {
            guard let glyph = glyphs[scalar.value] else { left += px / 2; continue }
            let w = glyph.full ? px : px / 2
            let stride = (w + 7) / 8
            for y in 0..<px {
                for x in 0..<w {
                    let cx = left + x, cy = top + y
                    if glyph.bytes[y * stride + x / 8] & (0x80 >> UInt8(x % 8)) == 0 || cx >= width || cy >= height { continue }
                    canvas[cy * width + cx] = 0xFFFFFF
                }
            }
            left += w
        }
        top += px + 8
    }
    let space = CGColorSpaceCreateDeviceRGB()
    var rgba = [UInt8](repeating: 255, count: width * height * 4)
    for (i, v) in canvas.enumerated() {
        rgba[i * 4] = UInt8(v >> 16 & 255); rgba[i * 4 + 1] = UInt8(v >> 8 & 255); rgba[i * 4 + 2] = UInt8(v & 255)
    }
    let big = CGContext(data: &rgba, width: width, height: height, bitsPerComponent: 8, bytesPerRow: width * 4,
                        space: space, bitmapInfo: CGImageAlphaInfo.noneSkipLast.rawValue)!
    guard let image = big.makeImage(),
          let dest = CGImageDestinationCreateWithURL(URL(fileURLWithPath: path) as CFURL, UTType.png.identifier as CFString, 1, nil)
    else { return }
    CGImageDestinationAddImage(dest, image, nil)
    CGImageDestinationFinalize(dest)
}

try? FileManager.default.createDirectory(atPath: outDir, withIntermediateDirectories: true)
var baked = [(Int, [UInt32: Glyph])]()
for px in sizes {
    let glyphs = bake(px: px)
    let bytes = encode(px: px, glyphs: glyphs)
    try Data(bytes).write(to: URL(fileURLWithPath: "\(outDir)/font\(px).bin"))
    print("font\(px).bin: \(glyphs.count) glyphs, \(bytes.count) bytes")
    baked.append((px, glyphs))
}
preview(baked, to: "\(outDir)/font_preview.png")
