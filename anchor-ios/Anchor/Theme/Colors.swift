import SwiftUI

// MARK: - Hex Color Initializer

extension Color {
    init(hex: UInt32) {
        self.init(
            red: Double((hex >> 16) & 0xFF) / 255.0,
            green: Double((hex >> 8) & 0xFF) / 255.0,
            blue: Double(hex & 0xFF) / 255.0
        )
    }

    // Dynamic Anchor Nord Slate tokens backed by ThemeStore.shared
    @MainActor static var anchorBg: Color { ThemeStore.shared.palette.bg }
    @MainActor static var anchorSurface: Color { ThemeStore.shared.palette.surface }
    @MainActor static var anchorBorder: Color { ThemeStore.shared.palette.border }
    @MainActor static var anchorSurfaceHigh: Color { ThemeStore.shared.palette.surfaceHigh }
    @MainActor static var anchorAccent: Color { ThemeStore.shared.palette.accent }
    @MainActor static var anchorAccentHover: Color { ThemeStore.shared.palette.accentHover }
    @MainActor static var anchorConnected: Color { ThemeStore.shared.palette.connected }
    @MainActor static var anchorDanger: Color { ThemeStore.shared.palette.danger }
    @MainActor static var anchorWarning: Color { ThemeStore.shared.palette.warning }
    @MainActor static var anchorTextPrimary: Color { ThemeStore.shared.palette.textPrimary }
    @MainActor static var anchorTextSecondary: Color { ThemeStore.shared.palette.textSecondary }
    @MainActor static var anchorTextMuted: Color { ThemeStore.shared.palette.textMuted }
    @MainActor static var anchorTextFaint: Color { ThemeStore.shared.palette.textFaint }

    // Legacy static aliases mapped to Anchor Nord Slate defaults
    static let anchorBlue40 = Color(hex: 0x5B9BEA)
    static let deepOcean = Color(hex: 0x3B4252)
    static let seaGreen40 = Color(hex: 0xA3BE8C)
    static let coralRed40 = Color(hex: 0xBF616A)
    static let charcoalBlack = Color(hex: 0x2E3440)
    static let darkGray = Color(hex: 0x3B4252)
    static let mediumGray = Color(hex: 0x9AA5B8)
    static let offWhite = Color(hex: 0xECEFF4)
    static let anchorGray = Color(hex: 0xD8DEE9)
    static let anchorSea = Color(hex: 0x5B9BEA)
    static let anchorGreen = Color(hex: 0xA3BE8C)
    static let anchorRed = Color(hex: 0xBF616A)
    static let anchorYellow = Color(hex: 0xEBCB8B)
}

// MARK: - Sharp 0pt Anchor UI Primitives (Taskias Nord Slate Grammar)

/// Sharp 0pt container with flat surface fill and crisp 1pt border.
/// Uses a 1pt `connected` green border when `isConnected == true` (no glowing dots).
struct AnchorCard<Content: View>: View {
    @EnvironmentObject private var themeStore: ThemeStore
    let isConnected: Bool
    let padding: CGFloat
    @ViewBuilder let content: () -> Content

    init(
        isConnected: Bool = false,
        padding: CGFloat = 14,
        @ViewBuilder content: @escaping () -> Content
    ) {
        self.isConnected = isConnected
        self.padding = padding
        self.content = content
    }

    var body: some View {
        let p = themeStore.palette
        content()
            .padding(padding)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(p.surface)
            .clipShape(Rectangle())
            .overlay {
                Rectangle()
                    .stroke(isConnected ? p.connected : p.border, lineWidth: 1)
            }
    }
}

/// Primary sky-filled button with dark ink text, sharp 0pt corners, uniform 34pt height.
struct AnchorPrimaryButton: View {
    @EnvironmentObject private var themeStore: ThemeStore
    let title: String
    var systemImage: String? = nil
    var fullWidth: Bool = false
    var isDisabled: Bool = false
    let action: () -> Void

    var body: some View {
        let p = themeStore.palette
        Button(action: action) {
            HStack(spacing: 6) {
                if let systemImage {
                    Image(systemName: systemImage)
                        .font(.system(size: 12, weight: .semibold))
                }
                Text(title)
                    .font(.system(size: 12.5, weight: .semibold))
                    .lineLimit(1)
            }
            .foregroundStyle(isDisabled ? p.textFaint : p.bg)
            .padding(.horizontal, 14)
            .frame(maxWidth: fullWidth ? .infinity : nil)
            .frame(height: 34)
            .background(isDisabled ? p.border.opacity(0.6) : p.accent)
            .clipShape(Rectangle())
            .overlay {
                Rectangle()
                    .stroke(isDisabled ? p.border : p.accent, lineWidth: 1)
            }
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .disabled(isDisabled)
    }
}

/// Quiet bordered secondary button matching Anchor Desktop's `quiet_btn` (34pt height, sharp 0pt).
struct AnchorSecondaryButton: View {
    @EnvironmentObject private var themeStore: ThemeStore
    let title: String
    var systemImage: String? = nil
    var destructive: Bool = false
    var fullWidth: Bool = false
    var isDisabled: Bool = false
    let action: () -> Void

    var body: some View {
        let p = themeStore.palette
        let fg: Color = isDisabled ? p.textFaint : (destructive ? p.danger : p.textSecondary)
        let borderCol: Color = isDisabled ? p.border : (destructive ? p.danger.opacity(0.7) : p.border)

        Button(action: action) {
            HStack(spacing: 6) {
                if let systemImage {
                    Image(systemName: systemImage)
                        .font(.system(size: 12, weight: .medium))
                }
                Text(title)
                    .font(.system(size: 12.5, weight: .medium))
                    .lineLimit(1)
            }
            .foregroundStyle(fg)
            .padding(.horizontal, 12)
            .frame(maxWidth: fullWidth ? .infinity : nil)
            .frame(height: 34)
            .background(p.bg)
            .clipShape(Rectangle())
            .overlay {
                Rectangle()
                    .stroke(borderCol, lineWidth: 1)
            }
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .disabled(isDisabled)
    }
}

/// Segmented / toggle chip matching Anchor Desktop's `seg_btn` (32pt height, sharp 0pt).
struct AnchorToggleChip: View {
    @EnvironmentObject private var themeStore: ThemeStore
    let title: String
    var systemImage: String? = nil
    let isActive: Bool
    let action: () -> Void

    var body: some View {
        let p = themeStore.palette
        Button(action: action) {
            HStack(spacing: 5) {
                if let systemImage {
                    Image(systemName: systemImage)
                        .font(.system(size: 11, weight: .medium))
                }
                Text(title)
                    .font(.system(size: 12, weight: isActive ? .semibold : .medium))
                    .lineLimit(1)
            }
            .foregroundStyle(isActive ? p.textPrimary : p.textFaint)
            .padding(.horizontal, 11)
            .frame(height: 32)
            .background(isActive ? p.surface : p.bg)
            .clipShape(Rectangle())
            .overlay {
                Rectangle()
                    .stroke(isActive ? p.accent : p.border, lineWidth: 1)
            }
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
    }
}

/// Crisp section subhead label.
struct AnchorSectionHeader: View {
    @EnvironmentObject private var themeStore: ThemeStore
    let title: String

    init(_ title: String) {
        self.title = title
    }

    var body: some View {
        Text(title)
            .font(.system(size: 11, weight: .semibold))
            .tracking(0.8)
            .foregroundStyle(themeStore.palette.textFaint)
            .textCase(.uppercase)
    }
}

/// Crisp 1pt horizontal divider using the active theme border color.
struct AnchorDivider: View {
    @EnvironmentObject private var themeStore: ThemeStore

    var body: some View {
        Rectangle()
            .fill(themeStore.palette.border)
            .frame(height: 1)
    }
}

/// Five-square palette swatch strip (sharp 0pt corners, 1pt border).
struct ThemeSwatchStrip: View {
    @EnvironmentObject private var themeStore: ThemeStore
    let colors: AnchorThemeColors

    var body: some View {
        let hexes = [colors.bg, colors.surface, colors.accent, colors.connected, colors.textPrimary]
        HStack(spacing: 3) {
            ForEach(Array(hexes.enumerated()), id: \.offset) { _, hex in
                let fill = ThemeSchema.parseHexColor(hex) ?? themeStore.palette.border
                Rectangle()
                    .fill(fill)
                    .frame(width: 12, height: 12)
                    .overlay {
                        Rectangle().stroke(themeStore.palette.border, lineWidth: 1)
                    }
            }
        }
    }
}

/// Canonical `AnchorLogo` image with tap-to-spin interaction.
/// Uses ONLY the bundled `AnchorLogo` asset.
struct AnchorSpinningLogo: View {
    var size: CGFloat = 56
    @State private var rotationDegrees: Double = 0

    var body: some View {
        Image("AnchorLogo")
            .resizable()
            .aspectRatio(contentMode: .fit)
            .frame(width: size, height: size)
            .rotationEffect(.degrees(rotationDegrees))
            .contentShape(Rectangle())
            .onTapGesture {
                withAnimation(.easeInOut(duration: 0.45)) {
                    rotationDegrees += 360
                }
            }
            .accessibilityLabel("Anchor")
    }
}
