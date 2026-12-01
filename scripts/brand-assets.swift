// Builds Abajoue's app assets from the brand images in assets/brand/.
//
//   swift scripts/brand-assets.swift
//
// Writes:
//   assets/brand/app-icon-1024.png  macOS app icon on Apple's grid (feed it to `pnpm tauri icon`)
//   src-tauri/icons/tray.png        menu bar template image, cropped tight so the cheeks show
//   src/assets/hamster.png          colored hamster head for the window header

import AppKit
import CoreGraphics
import ImageIO
import UniformTypeIdentifiers

let root = URL(fileURLWithPath: FileManager.default.currentDirectoryPath)
func path(_ relative: String) -> String { root.appendingPathComponent(relative).path }

// MARK: - Image helpers

func load(_ file: String) -> CGImage {
    guard
        let source = CGImageSourceCreateWithURL(URL(fileURLWithPath: file) as CFURL, nil),
        let image = CGImageSourceCreateImageAtIndex(source, 0, nil)
    else { fatalError("cannot read \(file)") }
    return image
}

func save(_ image: CGImage, _ file: String) {
    let url = URL(fileURLWithPath: file)
    try? FileManager.default.createDirectory(at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
    guard let dest = CGImageDestinationCreateWithURL(url as CFURL, UTType.png.identifier as CFString, 1, nil)
    else { fatalError("cannot write \(file)") }
    CGImageDestinationAddImage(dest, image, nil)
    guard CGImageDestinationFinalize(dest) else { fatalError("cannot write \(file)") }
    print("wrote \(file) (\(image.width)×\(image.height))")
}

func canvas(_ width: Int, _ height: Int) -> CGContext {
    let ctx = CGContext(
        data: nil, width: width, height: height, bitsPerComponent: 8, bytesPerRow: width * 4,
        space: CGColorSpace(name: CGColorSpace.sRGB)!,
        bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)!
    ctx.interpolationQuality = .high
    return ctx
}

/// RGBA pixels, first row at the top.
struct Pixels {
    var data: [UInt8]
    let width: Int
    let height: Int

    init(_ image: CGImage) {
        width = image.width
        height = image.height
        let ctx = canvas(width, height)
        ctx.draw(image, in: CGRect(x: 0, y: 0, width: width, height: height))
        let buffer = ctx.data!.bindMemory(to: UInt8.self, capacity: width * height * 4)
        data = Array(UnsafeBufferPointer(start: buffer, count: width * height * 4))
    }

    func rgba(_ x: Int, _ y: Int) -> (UInt8, UInt8, UInt8, UInt8) {
        let i = (y * width + x) * 4
        return (data[i], data[i + 1], data[i + 2], data[i + 3])
    }

    /// Bounding box (top-left origin) of the pixels passing `keep`.
    func bounds(columns: Range<Int>? = nil, _ keep: (UInt8, UInt8, UInt8, UInt8) -> Bool) -> CGRect {
        let xs = columns ?? 0..<width
        var minX = Int.max, minY = Int.max, maxX = -1, maxY = -1
        for y in 0..<height {
            for x in xs where keep(rgba(x, y).0, rgba(x, y).1, rgba(x, y).2, rgba(x, y).3) {
                minX = min(minX, x); maxX = max(maxX, x)
                minY = min(minY, y); maxY = max(maxY, y)
            }
        }
        precondition(maxX >= 0, "nothing found")
        return CGRect(x: minX, y: minY, width: maxX - minX + 1, height: maxY - minY + 1)
    }

    func image() -> CGImage {
        var copy = data
        let ctx = copy.withUnsafeMutableBytes { bytes in
            CGContext(
                data: bytes.baseAddress, width: width, height: height, bitsPerComponent: 8,
                bytesPerRow: width * 4, space: CGColorSpace(name: CGColorSpace.sRGB)!,
                bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)!
        }
        return ctx.makeImage()!
    }
}

/// Draws `image` scaled to fit `box` (aspect kept), centered.
func drawFitted(_ image: CGImage, in box: CGRect, on ctx: CGContext) {
    let scale = min(box.width / CGFloat(image.width), box.height / CGFloat(image.height))
    let size = CGSize(width: CGFloat(image.width) * scale, height: CGFloat(image.height) * scale)
    let origin = CGPoint(x: box.midX - size.width / 2, y: box.midY - size.height / 2)
    ctx.draw(image, in: CGRect(origin: origin, size: size))
}

// MARK: - App icon: the rounded square on Apple's 1024 grid (824 px body, soft shadow)

do {
    let source = load(path("assets/brand/app-icon.png"))
    var pixels = Pixels(source)
    let isWhite = { (r: UInt8, g: UInt8, b: UInt8, _: UInt8) in r > 244 && g > 244 && b > 244 }
    let body = pixels.bounds { r, g, b, a in !isWhite(r, g, b, a) }

    // The white around ChatGPT's rounded square becomes oat, so no white
    // corner can leak inside our own (slightly different) corner radius.
    let oat = pixels.rgba(Int(body.minX) + 40, Int(body.midY))
    for i in stride(from: 0, to: pixels.data.count, by: 4)
    where isWhite(pixels.data[i], pixels.data[i + 1], pixels.data[i + 2], 255) {
        pixels.data[i] = oat.0; pixels.data[i + 1] = oat.1; pixels.data[i + 2] = oat.2
    }
    let artwork = pixels.image().cropping(to: body)!

    let ctx = canvas(1024, 1024)
    let rect = CGRect(x: 100, y: 100, width: 824, height: 824)
    let shape = CGPath(roundedRect: rect, cornerWidth: 185, cornerHeight: 185, transform: nil)
    ctx.saveGState()
    ctx.setShadow(offset: CGSize(width: 0, height: -10), blur: 24, color: CGColor(gray: 0, alpha: 0.3))
    ctx.addPath(shape)
    ctx.setFillColor(CGColor(srgbRed: CGFloat(oat.0) / 255, green: CGFloat(oat.1) / 255, blue: CGFloat(oat.2) / 255, alpha: 1))
    ctx.fillPath()
    ctx.restoreGState()
    ctx.addPath(shape)
    ctx.clip()
    ctx.draw(artwork, in: rect)
    save(ctx.makeImage()!, path("assets/brand/app-icon-1024.png"))
}

// MARK: - Menu bar: tight crop, black + alpha (template image)

do {
    let source = load(path("assets/brand/menu-bar-glyph.png"))
    let glyph = Pixels(source).bounds { _, _, _, a in a > 40 }
    let cropped = source.cropping(to: glyph)!

    // Tauri shows tray icons at most 22 pt tall: 44 px is that at 2×. The
    // glyph gets 40 px of it, so it fills the menu bar slot.
    let height = 44, padding: CGFloat = 2
    let glyphHeight = CGFloat(height) - padding * 2
    let width = Int((glyph.width / glyph.height * glyphHeight + padding * 2).rounded(.up))
    let ctx = canvas(width, height)
    drawFitted(cropped, in: CGRect(x: padding, y: padding, width: CGFloat(width) - padding * 2, height: glyphHeight), on: ctx)
    ctx.setBlendMode(.sourceIn)
    ctx.setFillColor(CGColor(gray: 0, alpha: 1))
    ctx.fill(CGRect(x: 0, y: 0, width: width, height: height))
    save(ctx.makeImage()!, path("src-tauri/icons/tray.png"))
}

// MARK: - Header: the colored head from the full logo, without the name

do {
    let source = load(path("assets/brand/logo-wordmark.png"))
    let pixels = Pixels(source)
    // The head sits in the left third; the word "abajoue" starts after it.
    let head = pixels.bounds(columns: 0..<(source.width / 3)) { _, _, _, a in a > 40 }
    let cropped = source.cropping(to: head)!

    let height = 192
    let width = Int((head.width / head.height * CGFloat(height)).rounded())
    let ctx = canvas(width, height)
    ctx.draw(cropped, in: CGRect(x: 0, y: 0, width: width, height: height))
    save(ctx.makeImage()!, path("src/assets/hamster.png"))
}
