import SwiftUI
import UniformTypeIdentifiers

private enum ThemeColorSlot: String, CaseIterable, Identifiable {
    case bg
    case surface
    case border
    case accent
    case accentHover
    case icon
    case connected
    case danger
    case warning
    case textPrimary
    case textSecondary
    case textMuted

    var id: String { rawValue }

    var label: String {
        switch self {
        case .bg: return "Background (bg)"
        case .surface: return "Surface"
        case .border: return "Border"
        case .accent: return "Accent"
        case .accentHover: return "Accent Hover"
        case .icon: return "App Icon"
        case .connected: return "Connected"
        case .danger: return "Danger"
        case .warning: return "Warning"
        case .textPrimary: return "Text Primary"
        case .textSecondary: return "Text Secondary"
        case .textMuted: return "Text Muted"
        }
    }

    func value(in c: AnchorThemeColors) -> String {
        switch self {
        case .bg: return c.bg
        case .surface: return c.surface
        case .border: return c.border
        case .accent: return c.accent
        case .accentHover: return c.accentHover
        case .icon: return c.icon.isEmpty ? c.accent : c.icon
        case .connected: return c.connected
        case .danger: return c.danger
        case .warning: return c.warning
        case .textPrimary: return c.textPrimary
        case .textSecondary: return c.textSecondary
        case .textMuted: return c.textMuted
        }
    }

    func updating(_ c: AnchorThemeColors, to value: String) -> AnchorThemeColors {
        var copy = c
        switch self {
        case .bg: copy.bg = value
        case .surface: copy.surface = value
        case .border: copy.border = value
        case .accent: copy.accent = value
        case .accentHover: copy.accentHover = value
        case .icon: copy.icon = value
        case .connected: copy.connected = value
        case .danger: copy.danger = value
        case .warning: copy.warning = value
        case .textPrimary: copy.textPrimary = value
        case .textSecondary: copy.textSecondary = value
        case .textMuted: copy.textMuted = value
        }
        return copy
    }
}

struct ThemesView: View {
    @EnvironmentObject private var themeStore: ThemeStore
    @Environment(\.horizontalSizeClass) private var horizontalSizeClass

    let isConnected: Bool
    var onSyncToDesktop: ((Bool) -> Bool)? = nil

    @State private var draftName: String = ""
    @State private var draftId: String = ""
    @State private var draftColors: AnchorThemeColors = ThemeSchema.builtinThemes[0].colors
    @State private var selectedSlot: ThemeColorSlot = .accent
    @State private var hasLoadedDraft = false

    @State private var statusMessage: String?
    @State private var statusIsError = false
    @State private var showingImporter = false
    @State private var exportURL: URL?
    @State private var showingShareSheet = false

    private var isRegular: Bool { horizontalSizeClass == .regular }

    var body: some View {
        let p = themeStore.palette
        ScrollView {
            VStack(alignment: .leading, spacing: 18) {
                headerRow

                if let statusMessage {
                    statusBanner(message: statusMessage, isError: statusIsError)
                }

                installedThemesSection

                if !themeStore.desktopThemes.isEmpty {
                    desktopThemesSection
                }

                customThemeMakerSection
            }
            .padding(isRegular ? 24 : 16)
            .frame(maxWidth: 960, alignment: .leading)
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        .background(p.bg)
        .onAppear {
            if !hasLoadedDraft {
                loadIntoMaker(themeStore.activeTheme, showFeedback: false)
                hasLoadedDraft = true
            }
        }
        .fileImporter(
            isPresented: $showingImporter,
            allowedContentTypes: [.json, .plainText],
            allowsMultipleSelection: false
        ) { result in
            handleImport(result)
        }
        .sheet(isPresented: $showingShareSheet) {
            if let exportURL {
                ShareSheet(items: [exportURL])
            }
        }
    }

    // MARK: - Header

    private var headerRow: some View {
        let p = themeStore.palette
        return Group {
            if isRegular {
                HStack(alignment: .center, spacing: 12) {
                    VStack(alignment: .leading, spacing: 3) {
                        Text("Themes")
                            .font(.system(size: 16, weight: .semibold))
                            .foregroundStyle(p.textPrimary)
                        Text("Customize palette, import/export JSON, and sync with Desktop")
                            .font(.system(size: 12))
                            .foregroundStyle(p.textFaint)
                    }
                    Spacer()
                    AnchorSecondaryButton(title: "Import JSON") {
                        showingImporter = true
                    }
                    if onSyncToDesktop != nil {
                        AnchorSecondaryButton(title: "Sync themes", isDisabled: !isConnected) {
                            syncThemes(applyOnDesktop: false)
                        }
                        AnchorPrimaryButton(
                            title: "Sync & apply on Desktop",
                            isDisabled: !isConnected
                        ) {
                            syncThemes(applyOnDesktop: true)
                        }
                    }
                }
            } else {
                VStack(alignment: .leading, spacing: 10) {
                    Text("Customize palette, import/export JSON, and sync with Desktop")
                        .font(.system(size: 12))
                        .foregroundStyle(p.textFaint)
                    HStack(spacing: 8) {
                        AnchorSecondaryButton(title: "Import JSON", fullWidth: true) {
                            showingImporter = true
                        }
                        if onSyncToDesktop != nil {
                            AnchorSecondaryButton(
                                title: "Sync themes",
                                fullWidth: true,
                                isDisabled: !isConnected
                            ) {
                                syncThemes(applyOnDesktop: false)
                            }
                        }
                    }
                    if onSyncToDesktop != nil {
                        AnchorPrimaryButton(
                            title: "Sync & apply '\(themeStore.activeTheme.name)'",
                            fullWidth: true,
                            isDisabled: !isConnected
                        ) {
                            syncThemes(applyOnDesktop: true)
                        }
                    }
                }
            }
        }
    }

    // MARK: - Feedback Banner

    private func statusBanner(message: String, isError: Bool) -> some View {
        let p = themeStore.palette
        return HStack(spacing: 10) {
            Text(message)
                .font(.system(size: 12))
                .foregroundStyle(isError ? p.danger : p.textPrimary)
            Spacer()
            Button {
                statusMessage = nil
            } label: {
                Image(systemName: "xmark")
                    .font(.system(size: 11, weight: .semibold))
                    .foregroundStyle(p.textFaint)
            }
            .buttonStyle(.plain)
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 9)
        .background(p.surface)
        .overlay {
            Rectangle().stroke(isError ? p.danger : p.connected, lineWidth: 1)
        }
    }

    // MARK: - Installed Themes

    private var installedThemesSection: some View {
        VStack(alignment: .leading, spacing: 8) {
            AnchorSectionHeader("Installed themes (\(themeStore.installedThemes.count))")
            VStack(spacing: 8) {
                ForEach(themeStore.installedThemes) { theme in
                    installedThemeRow(theme)
                }
            }
        }
    }

    private func installedThemeRow(_ theme: AnchorThemeConfig) -> some View {
        let p = themeStore.palette
        let isActive = theme.id == themeStore.activeTheme.id
        let isBuiltin = ThemeSchema.isBuiltinId(theme.id)
        let metaText = isActive
            ? "\(theme.id) · active"
            : (isBuiltin ? "\(theme.id) · built-in" : theme.id)

        return AnchorCard(isConnected: isActive, padding: 12) {
            if isRegular {
                HStack(spacing: 12) {
                    ThemeSwatchStrip(colors: theme.colors)
                    Text(theme.name)
                        .font(.system(size: 13.5, weight: .medium))
                        .foregroundStyle(p.textPrimary)
                        .lineLimit(1)
                    Text(metaText)
                        .font(.system(size: 11, design: .monospaced))
                        .foregroundStyle(isActive ? p.connected : p.textFaint)
                        .lineLimit(1)
                    Spacer(minLength: 8)
                    themeRowButtons(theme: theme, isActive: isActive, isBuiltin: isBuiltin)
                }
            } else {
                VStack(alignment: .leading, spacing: 10) {
                    HStack(spacing: 8) {
                        ThemeSwatchStrip(colors: theme.colors)
                        Text(theme.name)
                            .font(.system(size: 14, weight: .medium))
                            .foregroundStyle(p.textPrimary)
                            .lineLimit(1)
                    }
                    Text(metaText)
                        .font(.system(size: 11, design: .monospaced))
                        .foregroundStyle(isActive ? p.connected : p.textFaint)
                    themeRowButtons(theme: theme, isActive: isActive, isBuiltin: isBuiltin)
                }
            }
        }
    }

    private func themeRowButtons(theme: AnchorThemeConfig, isActive: Bool, isBuiltin: Bool) -> some View {
        HStack(spacing: 6) {
            if !isActive {
                AnchorPrimaryButton(title: "Apply") {
                    do {
                        _ = try themeStore.applyTheme(theme.id)
                        showStatus("Applied '\(theme.name)'")
                    } catch {
                        showStatus(error.localizedDescription, isError: true)
                    }
                }
            }
            AnchorSecondaryButton(title: "Edit") {
                loadIntoMaker(theme, showFeedback: true)
            }
            AnchorSecondaryButton(title: "Export") {
                exportTheme(theme)
            }
            if !isBuiltin {
                AnchorSecondaryButton(title: "Delete", destructive: true) {
                    do {
                        try themeStore.deleteTheme(theme.id)
                        if isConnected { _ = onSyncToDesktop?(false) }
                        showStatus("Deleted '\(theme.id)'")
                    } catch {
                        showStatus(error.localizedDescription, isError: true)
                    }
                }
            }
        }
    }

    // MARK: - Desktop Synced Themes

    private var desktopThemesSection: some View {
        let p = themeStore.palette
        return VStack(alignment: .leading, spacing: 8) {
            AnchorSectionHeader("Desktop themes (sync & install)")
            VStack(spacing: 8) {
                ForEach(themeStore.desktopThemes) { theme in
                    let isActiveLocally = theme.id == themeStore.activeTheme.id
                    let isDesktopActive = theme.id == themeStore.desktopActiveThemeId
                    let metaText = isActiveLocally
                        ? "\(theme.id) · active here"
                        : (isDesktopActive ? "\(theme.id) · active on desktop" : theme.id)

                    AnchorCard(isConnected: isActiveLocally, padding: 12) {
                        HStack(spacing: 12) {
                            ThemeSwatchStrip(colors: theme.colors)
                            VStack(alignment: .leading, spacing: 2) {
                                Text(theme.name)
                                    .font(.system(size: 13.5, weight: .medium))
                                    .foregroundStyle(p.textPrimary)
                                    .lineLimit(1)
                                Text(metaText)
                                    .font(.system(size: 11, design: .monospaced))
                                    .foregroundStyle(isActiveLocally ? p.connected : p.textFaint)
                            }
                            Spacer(minLength: 8)
                            if !isActiveLocally {
                                AnchorPrimaryButton(title: "Install & Apply") {
                                    do {
                                        let saved = try themeStore.upsertTheme(theme)
                                        _ = try themeStore.applyTheme(saved.id)
                                        showStatus("Installed & applied '\(saved.name)'")
                                    } catch {
                                        showStatus(error.localizedDescription, isError: true)
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    // MARK: - Custom Theme Maker

    private var customThemeMakerSection: some View {
        let p = themeStore.palette
        let currentHex = selectedSlot.value(in: draftColors)
        let rgb = ThemeSchema.parseRgbTriplet(currentHex) ?? (0x2E, 0x34, 0x40)
        let previewColor = ThemeSchema.parseHexColor(currentHex) ?? p.danger

        return VStack(alignment: .leading, spacing: 8) {
            AnchorSectionHeader("Custom theme maker")

            AnchorCard(padding: 16) {
                VStack(alignment: .leading, spacing: 14) {
                    // Name + ID fields
                    if isRegular {
                        HStack(spacing: 12) {
                            makerTextField(label: "Theme name", text: $draftName, monospace: false)
                            makerIdField
                        }
                    } else {
                        VStack(spacing: 10) {
                            makerTextField(label: "Theme name", text: $draftName, monospace: false)
                            makerIdField
                        }
                    }

                    AnchorDivider()

                    // Color slots grid (2 columns on iPad, 1 column on iPhone)
                    let columns = isRegular
                        ? [GridItem(.flexible(), spacing: 10), GridItem(.flexible(), spacing: 10)]
                        : [GridItem(.flexible())]

                    LazyVGrid(columns: columns, spacing: 6) {
                        ForEach(ThemeColorSlot.allCases) { slot in
                            colorSlotRow(slot)
                        }
                    }

                    AnchorDivider()

                    // Active slot editor: preview swatch + #RRGGBB hex field + RGB sliders
                    HStack(spacing: 12) {
                        Rectangle()
                            .fill(previewColor)
                            .frame(width: 44, height: 44)
                            .overlay {
                                Rectangle().stroke(p.border, lineWidth: 1)
                            }

                        VStack(alignment: .leading, spacing: 4) {
                            Text("\(selectedSlot.label) (#RRGGBB)")
                                .font(.system(size: 11))
                                .foregroundStyle(p.textFaint)
                            TextField(
                                "#RRGGBB",
                                text: Binding(
                                    get: { selectedSlot.value(in: draftColors) },
                                    set: { raw in
                                        let filtered = raw.uppercased().filter {
                                            $0 == "#" || ($0 >= "0" && $0 <= "9") || ($0 >= "A" && $0 <= "F")
                                        }
                                        draftColors = selectedSlot.updating(draftColors, to: String(filtered.prefix(7)))
                                    }
                                )
                            )
                            .textFieldStyle(.plain)
                            .autocorrectionDisabled()
                            .textInputAutocapitalization(.characters)
                            .font(.system(size: 13, design: .monospaced))
                            .foregroundStyle(p.textPrimary)
                            .padding(.horizontal, 10)
                            .frame(height: 34)
                            .background(p.bg)
                            .overlay {
                                Rectangle().stroke(p.border, lineWidth: 1)
                            }
                        }
                    }

                    VStack(spacing: 6) {
                        rgbSliderRow(label: "R", value: rgb.r, tint: p.danger) { newR in
                            draftColors = selectedSlot.updating(
                                draftColors,
                                to: ThemeSchema.formatHex(r: newR, g: rgb.g, b: rgb.b)
                            )
                        }
                        rgbSliderRow(label: "G", value: rgb.g, tint: p.connected) { newG in
                            draftColors = selectedSlot.updating(
                                draftColors,
                                to: ThemeSchema.formatHex(r: rgb.r, g: newG, b: rgb.b)
                            )
                        }
                        rgbSliderRow(label: "B", value: rgb.b, tint: p.accent) { newB in
                            draftColors = selectedSlot.updating(
                                draftColors,
                                to: ThemeSchema.formatHex(r: rgb.r, g: rgb.g, b: newB)
                            )
                        }
                    }

                    HStack(spacing: 8) {
                        Spacer()
                        AnchorSecondaryButton(title: "Reset") {
                            loadIntoMaker(themeStore.activeTheme, showFeedback: false)
                            showStatus("Reset to '\(themeStore.activeTheme.name)'")
                        }
                        AnchorPrimaryButton(title: "Save & Apply") {
                            saveDraftTheme()
                        }
                    }
                }
            }
        }
    }

    private func makerTextField(label: String, text: Binding<String>, monospace: Bool) -> some View {
        let p = themeStore.palette
        return VStack(alignment: .leading, spacing: 4) {
            Text(label)
                .font(.system(size: 11))
                .foregroundStyle(p.textFaint)
            TextField(label, text: text)
                .textFieldStyle(.plain)
                .autocorrectionDisabled()
                .font(monospace ? .system(size: 12.5, design: .monospaced) : .system(size: 13))
                .foregroundStyle(p.textPrimary)
                .padding(.horizontal, 10)
                .frame(height: 36)
                .background(p.bg)
                .overlay {
                    Rectangle().stroke(p.border, lineWidth: 1)
                }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    private var makerIdField: some View {
        let p = themeStore.palette
        return VStack(alignment: .leading, spacing: 4) {
            Text("Unique ID (a-z, 0-9, -, _)")
                .font(.system(size: 11))
                .foregroundStyle(p.textFaint)
            TextField(
                "my-theme",
                text: Binding(
                    get: { draftId },
                    set: { raw in
                        let filtered = raw.lowercased().filter {
                            ($0 >= "a" && $0 <= "z") || ($0 >= "0" && $0 <= "9") || $0 == "-" || $0 == "_"
                        }
                        draftId = String(filtered.prefix(64))
                    }
                )
            )
            .textFieldStyle(.plain)
            .autocorrectionDisabled()
            .textInputAutocapitalization(.never)
            .font(.system(size: 12.5, design: .monospaced))
            .foregroundStyle(p.textPrimary)
            .padding(.horizontal, 10)
            .frame(height: 36)
            .background(p.bg)
            .overlay {
                Rectangle().stroke(p.border, lineWidth: 1)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    private func colorSlotRow(_ slot: ThemeColorSlot) -> some View {
        let p = themeStore.palette
        let hex = slot.value(in: draftColors)
        let parsed = ThemeSchema.parseHexColor(hex)
        let isSelected = selectedSlot == slot

        return Button {
            selectedSlot = slot
        } label: {
            HStack(spacing: 8) {
                Rectangle()
                    .fill(parsed ?? p.danger)
                    .frame(width: 14, height: 14)
                    .overlay {
                        Rectangle().stroke(p.border, lineWidth: 1)
                    }
                Text(slot.label)
                    .font(.system(size: 12.5))
                    .foregroundStyle(p.textPrimary)
                    .lineLimit(1)
                Spacer(minLength: 4)
                Text(hex)
                    .font(.system(size: 11.5, design: .monospaced))
                    .foregroundStyle(parsed != nil ? p.textMuted : p.danger)
            }
            .padding(.horizontal, 10)
            .frame(height: 34)
            .background(isSelected ? p.surfaceHigh : p.bg)
            .overlay {
                Rectangle().stroke(isSelected ? p.accent : p.border, lineWidth: 1)
            }
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
    }

    private func rgbSliderRow(
        label: String,
        value: Int,
        tint: Color,
        onChange: @escaping (Int) -> Void
    ) -> some View {
        let p = themeStore.palette
        return HStack(spacing: 10) {
            Text(label)
                .font(.system(size: 11.5, weight: .semibold, design: .monospaced))
                .foregroundStyle(p.textMuted)
                .frame(width: 16, alignment: .leading)
            Slider(
                value: Binding(
                    get: { Double(value) },
                    set: { onChange(Int($0.rounded())) }
                ),
                in: 0...255
            )
            .tint(tint)
            Text(String(format: "%3d", value))
                .font(.system(size: 11.5, design: .monospaced))
                .foregroundStyle(p.textMuted)
                .frame(width: 30, alignment: .trailing)
        }
    }

    // MARK: - Actions

    private func showStatus(_ message: String, isError: Bool = false) {
        statusMessage = message
        statusIsError = isError
    }

    private func loadIntoMaker(_ cfg: AnchorThemeConfig, showFeedback: Bool) {
        if ThemeSchema.isBuiltinId(cfg.id) {
            draftName = "\(cfg.name) Custom"
            draftId = "\(cfg.id)-custom"
        } else {
            draftName = cfg.name
            draftId = cfg.id
        }
        draftColors = cfg.colors
        if showFeedback {
            showStatus("Loaded '\(cfg.name)' into theme maker")
        }
    }

    private func saveDraftTheme() {
        let config = AnchorThemeConfig(
            schemaVersion: ThemeSchema.schemaVersion,
            id: draftId.trimmingCharacters(in: .whitespacesAndNewlines),
            name: draftName.trimmingCharacters(in: .whitespacesAndNewlines),
            colors: draftColors
        )
        do {
            let saved = try themeStore.upsertTheme(config)
            _ = try themeStore.applyTheme(saved.id)
            draftId = saved.id
            draftName = saved.name
            draftColors = saved.colors
            if isConnected { _ = onSyncToDesktop?(false) }
            showStatus("Saved & applied '\(saved.name)' (\(saved.id))")
        } catch {
            showStatus(error.localizedDescription, isError: true)
        }
    }

    private func syncThemes(applyOnDesktop: Bool) {
        guard let onSyncToDesktop else { return }
        if onSyncToDesktop(applyOnDesktop) {
            if applyOnDesktop {
                showStatus("Synced & applied '\(themeStore.activeTheme.name)' on Desktop")
            } else {
                showStatus("Synced \(themeStore.installedThemes.count) themes to Desktop")
            }
        } else {
            showStatus("Connect to Desktop to sync themes", isError: true)
        }
    }

    private func exportTheme(_ theme: AnchorThemeConfig) {
        do {
            exportURL = try themeStore.exportURL(for: theme)
            showingShareSheet = true
        } catch {
            showStatus(error.localizedDescription, isError: true)
        }
    }

    private func handleImport(_ result: Result<[URL], Error>) {
        guard case .success(let urls) = result, let url = urls.first else { return }
        let accessed = url.startAccessingSecurityScopedResource()
        defer { if accessed { url.stopAccessingSecurityScopedResource() } }

        do {
            let data = try Data(contentsOf: url)
            guard data.count <= ThemeSchema.maxThemeJsonBytes else {
                throw ThemeValidationError.jsonTooLarge(data.count)
            }
            let raw = String(decoding: data, as: UTF8.self)
            let imported = try themeStore.importJson(raw)
            _ = try themeStore.applyTheme(imported.id)
            if isConnected { _ = onSyncToDesktop?(false) }
            showStatus("Imported & applied '\(imported.name)' (\(imported.id))")
        } catch {
            showStatus(error.localizedDescription, isError: true)
        }
    }
}

#if DEBUG
struct ThemesView_Previews: PreviewProvider {
    static var previews: some View {
        ThemesView(isConnected: true)
            .environmentObject(ThemeStore.shared)
            .preferredColorScheme(.dark)
    }
}
#endif
