import SwiftUI

/// Canonical iPadOS / iOS iconography matching `docs/developer/iconography.md`.
///
/// Prefers crisp outlined SF Symbols (`weight: .regular`) to match the 1.75px
/// Zed / Lucide stroke grammar used on Desktop and Android. Brand marks always
/// render the bundled `AnchorLogo` asset via `AnchorIcons.logo(size:)`.
enum AnchorIcons {
    // MARK: - Canonical Feature Icons (docs/developer/iconography.md)

    static let sailboat = "sailboat"
    static let monitor = "display"
    static let folder = "folder"
    static let arrowUpRight = "arrow.up.right"
    static let message = "message"
    static let camera = "camera"
    static let cameraFlip = "arrow.triangle.2.circlepath.camera"
    static let music = "music.note"
    static let skipPrev = "backward.end"
    static let play = "play"
    static let pause = "pause"
    static let skipNext = "forward.end"
    static let bell = "bell"
    static let clipboard = "doc.on.clipboard"
    static let terminal = "terminal"
    static let fileText = "doc.text"
    static let palette = "paintpalette"
    static let sliders = "slider.horizontal.3"
    static let wifi = "wifi"
    static let usb = "cable.connector"
    static let bluetooth = "antenna.radiowaves.left.and.right"
    static let globe = "globe"
    static let linkOff = "wifi.slash"

    // MARK: - iPadOS UI Control Icons

    static let pointer = "cursorarrow.motionlines"
    static let more = "square.grid.2x2"
    static let keyboard = "keyboard"
    static let fullscreen = "arrow.up.left.and.arrow.down.right"
    static let close = "xmark"
    static let chevronDown = "chevron.down"
    static let checkmark = "checkmark"
    static let plus = "plus"

    // MARK: - Canonical Brand Mark & Helpers

    static let logoAssetName = "AnchorLogo"

    /// Renders the single canonical tilted Anchor logo asset (`AnchorLogo`).
    static func logo(size: CGFloat) -> some View {
        Image(logoAssetName)
            .resizable()
            .scaledToFit()
            .frame(width: size, height: size)
    }

    /// Renders an outlined SF Symbol using `.regular` weight to match the
    /// Desktop / Android 1.75px line-art stroke weight.
    static func symbol(_ name: String, size: CGFloat = 14, weight: Font.Weight = .regular) -> some View {
        Image(systemName: name)
            .font(.system(size: size, weight: weight))
    }
}
