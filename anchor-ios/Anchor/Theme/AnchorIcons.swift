import SwiftUI

/// Canonical iPadOS / iOS iconography matching `docs/developer/iconography.md`.
///
/// Uses the exact `24x24` `1.75px` vector SVGs synced from
/// `anchor-desktop/assets/icons/ic_*.svg` into `Assets.xcassets` as template
/// imagesets, so Desktop, Android, and iPadOS render pixel-identical line art.
/// Brand marks always render the bundled `AnchorLogo` asset via
/// `AnchorIcons.logo(size:)`.
enum AnchorIcons {
    // MARK: - Canonical Vector Icons (synced from anchor-desktop/assets/icons/ic_*.svg)

    static let sailboat = "ic_sailboat"
    static let monitor = "ic_monitor"
    static let folder = "ic_folder"
    static let arrowUpRight = "ic_arrow_up_right"
    static let message = "ic_message"
    static let camera = "ic_camera"
    static let cameraFlip = "ic_camera_flip"
    static let music = "ic_music"
    static let skipPrev = "ic_skip_prev"
    static let play = "ic_play"
    static let pause = "ic_pause"
    static let skipNext = "ic_skip_next"
    static let bell = "ic_bell"
    static let clipboard = "ic_clipboard"
    static let terminal = "ic_terminal"
    static let fileText = "ic_file_text"
    static let fileImage = "ic_file_image"
    static let fileVideo = "ic_file_video"
    static let palette = "ic_palette"
    static let sliders = "ic_sliders"
    static let wifi = "ic_wifi"
    static let usb = "ic_usb"
    static let bluetooth = "ic_bluetooth"
    static let globe = "ic_globe"
    static let linkOff = "ic_link_off"
    static let pointer = "ic_mouse_pointer"
    static let close = "ic_close"
    static let chevronDown = "ic_chevron_down"
    static let chevronRight = "ic_chevron_right"
    static let arrowBack = "ic_arrow_back"
    static let menu = "ic_menu"
    static let trash = "ic_trash"
    static let send = "ic_send"

    // MARK: - iPadOS-only UI Control Icons (no desktop SVG counterpart)

    static let more = "square.grid.2x2"
    static let keyboard = "keyboard"
    static let fullscreen = "arrow.up.left.and.arrow.down.right"
    static let checkmark = "checkmark"
    static let plus = "plus"

    // MARK: - Canonical Brand Mark & Helpers

    static let logoAssetName = "AnchorLogo"

    /// Renders the single canonical tilted Anchor logo vector (`AnchorLogo`)
    /// as a template so it scales cleanly and tints live with the active theme.
    static func logo(size: CGFloat) -> some View {
        Image(logoAssetName)
            .renderingMode(.template)
            .resizable()
            .scaledToFit()
            .frame(width: size, height: size)
    }

    /// Renders a canonical vector template icon (`ic_*` from `Assets.xcassets`)
    /// or falls back to an outlined SF Symbol for iPadOS-only controls.
    @ViewBuilder
    static func symbol(_ name: String, size: CGFloat = 14, weight: Font.Weight = .regular) -> some View {
        if name.hasPrefix("ic_") {
            Image(name)
                .renderingMode(.template)
                .resizable()
                .scaledToFit()
                .frame(width: size, height: size)
        } else {
            Image(systemName: name)
                .font(.system(size: size, weight: weight))
        }
    }
}
