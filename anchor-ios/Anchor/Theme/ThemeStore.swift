import Foundation
import SwiftUI

/// Color tokens matching Anchor Desktop and Android's versioned theme JSON schema.
struct AnchorThemeColors: Codable, Equatable, Hashable {
    var bg: String
    var surface: String
    var border: String
    var accent: String
    var accentHover: String
    var connected: String
    var danger: String
    var warning: String
    var textPrimary: String
    var textSecondary: String
    var textMuted: String
    var icon: String

    enum CodingKeys: String, CodingKey {
        case bg
        case surface
        case border
        case accent
        case accentHover = "accent_hover"
        case connected
        case danger
        case warning
        case textPrimary = "text_primary"
        case textSecondary = "text_secondary"
        case textMuted = "text_muted"
        case icon
    }

    init(
        bg: String,
        surface: String,
        border: String,
        accent: String,
        accentHover: String,
        connected: String,
        danger: String,
        warning: String,
        textPrimary: String,
        textSecondary: String,
        textMuted: String,
        icon: String = ""
    ) {
        self.bg = bg
        self.surface = surface
        self.border = border
        self.accent = accent
        self.accentHover = accentHover
        self.connected = connected
        self.danger = danger
        self.warning = warning
        self.textPrimary = textPrimary
        self.textSecondary = textSecondary
        self.textMuted = textMuted
        self.icon = icon
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        bg = try c.decode(String.self, forKey: .bg)
        surface = try c.decode(String.self, forKey: .surface)
        border = try c.decode(String.self, forKey: .border)
        accent = try c.decode(String.self, forKey: .accent)
        accentHover = try c.decode(String.self, forKey: .accentHover)
        connected = try c.decode(String.self, forKey: .connected)
        danger = try c.decode(String.self, forKey: .danger)
        warning = try c.decode(String.self, forKey: .warning)
        textPrimary = try c.decode(String.self, forKey: .textPrimary)
        textSecondary = try c.decode(String.self, forKey: .textSecondary)
        textMuted = try c.decode(String.self, forKey: .textMuted)
        icon = try c.decodeIfPresent(String.self, forKey: .icon) ?? ""
    }
}

/// Versioned theme configuration (`schema_version = 1`).
struct AnchorThemeConfig: Codable, Identifiable, Equatable, Hashable {
    var schemaVersion: Int
    var id: String
    var name: String
    var colors: AnchorThemeColors

    enum CodingKeys: String, CodingKey {
        case schemaVersion = "schema_version"
        case id
        case name
        case colors
    }

    init(
        schemaVersion: Int = ThemeSchema.schemaVersion,
        id: String,
        name: String,
        colors: AnchorThemeColors
    ) {
        self.schemaVersion = schemaVersion
        self.id = id
        self.name = name
        self.colors = colors
    }
}

enum ThemeValidationError: LocalizedError, Equatable {
    case unsupportedSchemaVersion(Int)
    case invalidId(String)
    case emptyName
    case nameTooLong
    case invalidHex(field: String, value: String)
    case jsonTooLarge(Int)
    case invalidJson(String)
    case themeNotFound(String)
    case cannotDeleteBuiltin(String)

    var errorDescription: String? {
        switch self {
        case .unsupportedSchemaVersion(let v):
            return "Unsupported theme schema_version \(v) (expected \(ThemeSchema.schemaVersion))"
        case .invalidId(let id):
            return "Invalid theme id '\(id)': must be 1–64 chars matching ^[a-z0-9][a-z0-9_-]{0,63}$"
        case .emptyName:
            return "Theme name must not be empty"
        case .nameTooLong:
            return "Theme name must be at most 64 characters"
        case .invalidHex(let field, let value):
            return "Invalid hex color for '\(field)': '\(value)' (expected #RRGGBB)"
        case .jsonTooLarge(let bytes):
            return "Theme JSON too large (\(bytes) bytes; max \(ThemeSchema.maxThemeJsonBytes) bytes)"
        case .invalidJson(let detail):
            return "Invalid theme JSON: \(detail)"
        case .themeNotFound(let id):
            return "Theme '\(id)' not found"
        case .cannotDeleteBuiltin(let id):
            return "Cannot delete built-in theme '\(id)'"
        }
    }
}

enum ThemeSchema {
    static let schemaVersion = 1
    static let maxThemeJsonBytes = 32 * 1024
    static let defaultThemeId = "anchor-nord"

    static let builtinThemes: [AnchorThemeConfig] = [
        AnchorThemeConfig(
            id: "anchor-nord",
            name: "Anchor Nord",
            colors: AnchorThemeColors(
                bg: "#2E3440",
                surface: "#3B4252",
                border: "#434C5E",
                accent: "#5B9BEA",
                accentHover: "#73AEF0",
                connected: "#A3BE8C",
                danger: "#BF616A",
                warning: "#EBCB8B",
                textPrimary: "#ECEFF4",
                textSecondary: "#E5E9F0",
                textMuted: "#D8DEE9"
            )
        ),
        AnchorThemeConfig(
            id: "catppuccin-mocha",
            name: "Catppuccin Mocha",
            colors: AnchorThemeColors(
                bg: "#1E1E2E",
                surface: "#313244",
                border: "#45475A",
                accent: "#89B4FA",
                accentHover: "#B4BEFE",
                connected: "#A6E3A1",
                danger: "#F38BA8",
                warning: "#F9E2AF",
                textPrimary: "#CDD6F4",
                textSecondary: "#BAC2DE",
                textMuted: "#A6ADC8"
            )
        ),
        AnchorThemeConfig(
            id: "tokyo-night",
            name: "Tokyo Night",
            colors: AnchorThemeColors(
                bg: "#1A1B26",
                surface: "#24283B",
                border: "#414868",
                accent: "#7AA2F7",
                accentHover: "#89B4FA",
                connected: "#9ECE6A",
                danger: "#F7768E",
                warning: "#E0AF68",
                textPrimary: "#C0CAF5",
                textSecondary: "#A9B1D6",
                textMuted: "#9AA5CE"
            )
        ),
        AnchorThemeConfig(
            id: "gruvbox-dark",
            name: "Gruvbox Dark",
            colors: AnchorThemeColors(
                bg: "#282828",
                surface: "#3C3836",
                border: "#504945",
                accent: "#83A598",
                accentHover: "#8EC07C",
                connected: "#B8BB26",
                danger: "#FB4934",
                warning: "#FABD2F",
                textPrimary: "#EBDBB2",
                textSecondary: "#D5C4A1",
                textMuted: "#BDAE93"
            )
        ),
        AnchorThemeConfig(
            id: "everforest-dark",
            name: "Everforest Dark",
            colors: AnchorThemeColors(
                bg: "#2D353B",
                surface: "#343F44",
                border: "#475258",
                accent: "#7FBBB3",
                accentHover: "#83C092",
                connected: "#A7C080",
                danger: "#E67E80",
                warning: "#DBBC7F",
                textPrimary: "#D3C6AA",
                textSecondary: "#C5B9A0",
                textMuted: "#9DA9A0"
            )
        ),
    ]

    private static let builtinIds: Set<String> = Set(builtinThemes.map(\.id))

    static func isBuiltinId(_ id: String) -> Bool {
        builtinIds.contains(id)
    }

    static func validateId(_ id: String) throws -> String {
        guard !id.isEmpty, id.count <= 64 else {
            throw ThemeValidationError.invalidId(id)
        }
        guard let first = id.first, (first >= "a" && first <= "z") || (first >= "0" && first <= "9") else {
            throw ThemeValidationError.invalidId(id)
        }
        for ch in id {
            let valid = (ch >= "a" && ch <= "z") || (ch >= "0" && ch <= "9") || ch == "-" || ch == "_"
            if !valid {
                throw ThemeValidationError.invalidId(id)
            }
        }
        return id
    }

    static func sanitizeName(_ name: String) throws -> String {
        let filteredScalars = name.unicodeScalars.filter { !CharacterSet.controlCharacters.contains($0) }
        let cleaned = String(String.UnicodeScalarView(filteredScalars)).trimmingCharacters(in: .whitespacesAndNewlines)
        guard !cleaned.isEmpty else { throw ThemeValidationError.emptyName }
        guard cleaned.count <= 64 else { throw ThemeValidationError.nameTooLong }
        return cleaned
    }

    static func validateHex(field: String, value: String) throws -> String {
        guard value.count == 7, value.first == "#" else {
            throw ThemeValidationError.invalidHex(field: field, value: value)
        }
        for ch in value.dropFirst() {
            let isHex = (ch >= "0" && ch <= "9") || (ch >= "A" && ch <= "F") || (ch >= "a" && ch <= "f")
            if !isHex {
                throw ThemeValidationError.invalidHex(field: field, value: value)
            }
        }
        return value.uppercased()
    }

    static func parseRgbTriplet(_ hex: String) -> (r: Int, g: Int, b: Int)? {
        guard hex.count == 7, hex.first == "#",
              let value = UInt32(hex.dropFirst(), radix: 16) else { return nil }
        return (
            r: Int((value >> 16) & 0xFF),
            g: Int((value >> 8) & 0xFF),
            b: Int(value & 0xFF)
        )
    }

    static func formatHex(r: Int, g: Int, b: Int) -> String {
        let cr = max(0, min(255, r))
        let cg = max(0, min(255, g))
        let cb = max(0, min(255, b))
        return String(format: "#%02X%02X%02X", cr, cg, cb)
    }

    static func parseHexColor(_ hex: String) -> Color? {
        guard let rgb = parseRgbTriplet(hex) else { return nil }
        return Color(
            red: Double(rgb.r) / 255.0,
            green: Double(rgb.g) / 255.0,
            blue: Double(rgb.b) / 255.0
        )
    }

    static func validateAndNormalize(_ config: AnchorThemeConfig) throws -> AnchorThemeConfig {
        guard config.schemaVersion == schemaVersion else {
            throw ThemeValidationError.unsupportedSchemaVersion(config.schemaVersion)
        }
        let id = try validateId(config.id)
        let name = try sanitizeName(config.name)
        let c = config.colors
        let normalizedAccent = try validateHex(field: "accent", value: c.accent)
        let trimmedIcon = c.icon.trimmingCharacters(in: .whitespacesAndNewlines)
        let normalizedIcon = trimmedIcon.isEmpty
            ? normalizedAccent
            : try validateHex(field: "icon", value: trimmedIcon)

        let normalizedColors = AnchorThemeColors(
            bg: try validateHex(field: "bg", value: c.bg),
            surface: try validateHex(field: "surface", value: c.surface),
            border: try validateHex(field: "border", value: c.border),
            accent: normalizedAccent,
            accentHover: try validateHex(field: "accent_hover", value: c.accentHover),
            connected: try validateHex(field: "connected", value: c.connected),
            danger: try validateHex(field: "danger", value: c.danger),
            warning: try validateHex(field: "warning", value: c.warning),
            textPrimary: try validateHex(field: "text_primary", value: c.textPrimary),
            textSecondary: try validateHex(field: "text_secondary", value: c.textSecondary),
            textMuted: try validateHex(field: "text_muted", value: c.textMuted),
            icon: normalizedIcon
        )
        return AnchorThemeConfig(
            schemaVersion: schemaVersion,
            id: id,
            name: name,
            colors: normalizedColors
        )
    }

    static func parseJson(_ raw: String) throws -> AnchorThemeConfig {
        let data = Data(raw.utf8)
        guard data.count <= maxThemeJsonBytes else {
            throw ThemeValidationError.jsonTooLarge(data.count)
        }
        let decoded: AnchorThemeConfig
        do {
            decoded = try JSONDecoder().decode(AnchorThemeConfig.self, from: data)
        } catch {
            throw ThemeValidationError.invalidJson(error.localizedDescription)
        }
        return try validateAndNormalize(decoded)
    }

    static func toJsonPretty(_ config: AnchorThemeConfig) throws -> String {
        let normalized = try validateAndNormalize(config)
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.prettyPrinted, .sortedKeys]
        let data = try encoder.encode(normalized)
        return String(decoding: data, as: UTF8.self)
    }

    static func toJsonCompact(_ config: AnchorThemeConfig) throws -> String {
        let normalized = try validateAndNormalize(config)
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.sortedKeys]
        let data = try encoder.encode(normalized)
        return String(decoding: data, as: UTF8.self)
    }
}

/// Resolved live SwiftUI colors for the active Anchor theme.
struct AnchorPalette: Equatable {
    let bg: Color
    let surface: Color
    let border: Color
    let surfaceHigh: Color
    let accent: Color
    let accentHover: Color
    let icon: Color
    let connected: Color
    let danger: Color
    let warning: Color
    let textPrimary: Color
    let textSecondary: Color
    let textMuted: Color
    let textFaint: Color

    static let nordDefault = AnchorPalette(config: ThemeSchema.builtinThemes[0])

    init(config: AnchorThemeConfig) {
        let c = config.colors
        let bgRgb = ThemeSchema.parseRgbTriplet(c.bg) ?? (0x2E, 0x34, 0x40)
        let borderRgb = ThemeSchema.parseRgbTriplet(c.border) ?? (0x43, 0x4C, 0x5E)
        let mutedRgb = ThemeSchema.parseRgbTriplet(c.textMuted) ?? (0xD8, 0xDE, 0xE9)

        bg = ThemeSchema.parseHexColor(c.bg) ?? Color(hex: 0x2E3440)
        surface = ThemeSchema.parseHexColor(c.surface) ?? Color(hex: 0x3B4252)
        border = ThemeSchema.parseHexColor(c.border) ?? Color(hex: 0x434C5E)
        surfaceHigh = Self.lerp(borderRgb, (255, 255, 255), t: 0.08)

        let parsedAccent = ThemeSchema.parseHexColor(c.accent) ?? Color(hex: 0x5B9BEA)
        accent = parsedAccent
        accentHover = ThemeSchema.parseHexColor(c.accentHover) ?? Color(hex: 0x73AEF0)
        icon = ThemeSchema.parseHexColor(c.icon) ?? parsedAccent
        connected = ThemeSchema.parseHexColor(c.connected) ?? Color(hex: 0xA3BE8C)
        danger = ThemeSchema.parseHexColor(c.danger) ?? Color(hex: 0xBF616A)
        warning = ThemeSchema.parseHexColor(c.warning) ?? Color(hex: 0xEBCB8B)

        textPrimary = ThemeSchema.parseHexColor(c.textPrimary) ?? Color(hex: 0xECEFF4)
        textSecondary = ThemeSchema.parseHexColor(c.textSecondary) ?? Color(hex: 0xE5E9F0)
        textMuted = ThemeSchema.parseHexColor(c.textMuted) ?? Color(hex: 0xD8DEE9)

        if config.id == ThemeSchema.defaultThemeId && c.bg == "#2E3440" && c.textMuted == "#D8DEE9" {
            textFaint = Color(hex: 0x9AA5B8)
        } else {
            textFaint = Self.lerp(bgRgb, mutedRgb, t: 0.62)
        }
    }

    private static func lerp(
        _ a: (r: Int, g: Int, b: Int),
        _ b: (r: Int, g: Int, b: Int),
        t: Double
    ) -> Color {
        let r = (Double(a.r) + (Double(b.r) - Double(a.r)) * t) / 255.0
        let g = (Double(a.g) + (Double(b.g) - Double(a.g)) * t) / 255.0
        let bl = (Double(a.b) + (Double(b.b) - Double(a.b)) * t) / 255.0
        return Color(red: r, green: g, blue: bl)
    }
}

/// Reactive theme store backed by UserDefaults with all 5 built-in presets,
/// custom theme CRUD, JSON import/export, and Desktop-synced theme catalog support.
@MainActor
final class ThemeStore: ObservableObject {
    static let shared = ThemeStore()

    private static let activeThemeIdKey = "anchor_active_theme_id"
    private static let customThemesKey = "anchor_custom_themes_v1"

    private let defaults: UserDefaults
    private var themesById: [String: AnchorThemeConfig] = [:]

    @Published private(set) var installedThemes: [AnchorThemeConfig] = ThemeSchema.builtinThemes
    @Published private(set) var activeTheme: AnchorThemeConfig = ThemeSchema.builtinThemes[0]
    @Published private(set) var palette: AnchorPalette = .nordDefault
    @Published private(set) var desktopThemes: [AnchorThemeConfig] = []
    @Published private(set) var desktopActiveThemeId: String?

    init(defaults: UserDefaults = .standard) {
        self.defaults = defaults
        load()
    }

    private func load() {
        themesById.removeAll()
        for preset in ThemeSchema.builtinThemes {
            themesById[preset.id] = preset
        }

        if let savedArray = defaults.stringArray(forKey: Self.customThemesKey) {
            for raw in savedArray {
                if let cfg = try? ThemeSchema.parseJson(raw) {
                    themesById[cfg.id] = cfg
                }
            }
        }

        let savedId = defaults.string(forKey: Self.activeThemeIdKey)?.trimmingCharacters(in: .whitespacesAndNewlines)
        let chosen = (savedId.flatMap { themesById[$0] })
            ?? themesById[ThemeSchema.defaultThemeId]
            ?? ThemeSchema.builtinThemes[0]

        installedThemes = sortedThemes()
        activeTheme = chosen
        palette = AnchorPalette(config: chosen)
    }

    private func sortedThemes() -> [AnchorThemeConfig] {
        let builtins = ThemeSchema.builtinThemes.compactMap { themesById[$0.id] }
        let custom = themesById.values
            .filter { !ThemeSchema.isBuiltinId($0.id) }
            .sorted {
                let lhs = $0.name.lowercased()
                let rhs = $1.name.lowercased()
                return lhs == rhs ? $0.id < $1.id : lhs < rhs
            }
        return builtins + custom
    }

    private func persistCustomThemes() {
        let serialized = themesById.values
            .filter { !ThemeSchema.isBuiltinId($0.id) }
            .compactMap { try? ThemeSchema.toJsonCompact($0) }
        defaults.set(serialized, forKey: Self.customThemesKey)
    }

    @discardableResult
    func applyTheme(_ id: String) throws -> AnchorThemeConfig {
        guard let config = themesById[id] else {
            throw ThemeValidationError.themeNotFound(id)
        }
        defaults.set(config.id, forKey: Self.activeThemeIdKey)
        activeTheme = config
        palette = AnchorPalette(config: config)
        return config
    }

    @discardableResult
    func upsertTheme(_ config: AnchorThemeConfig) throws -> AnchorThemeConfig {
        let normalized = try ThemeSchema.validateAndNormalize(config)
        themesById[normalized.id] = normalized
        persistCustomThemes()
        installedThemes = sortedThemes()
        if activeTheme.id == normalized.id {
            activeTheme = normalized
            palette = AnchorPalette(config: normalized)
        }
        return normalized
    }

    @discardableResult
    func importJson(_ raw: String) throws -> AnchorThemeConfig {
        let parsed = try ThemeSchema.parseJson(raw)
        return try upsertTheme(parsed)
    }

    func deleteTheme(_ id: String) throws {
        let validId = try ThemeSchema.validateId(id)
        if ThemeSchema.isBuiltinId(validId) {
            throw ThemeValidationError.cannotDeleteBuiltin(validId)
        }
        guard themesById.removeValue(forKey: validId) != nil else {
            throw ThemeValidationError.themeNotFound(validId)
        }
        persistCustomThemes()
        installedThemes = sortedThemes()
        if activeTheme.id == validId {
            let fallback = themesById[ThemeSchema.defaultThemeId] ?? ThemeSchema.builtinThemes[0]
            defaults.set(fallback.id, forKey: Self.activeThemeIdKey)
            activeTheme = fallback
            palette = AnchorPalette(config: fallback)
        }
    }

    func onRemoteCatalogReceived(jsonEntries: [String], remoteActiveId: String?) {
        var valid: [String: AnchorThemeConfig] = [:]
        var orderedIds: [String] = []
        for raw in jsonEntries.prefix(64) {
            if let cfg = try? ThemeSchema.parseJson(raw) {
                if valid[cfg.id] == nil {
                    orderedIds.append(cfg.id)
                }
                valid[cfg.id] = cfg
            }
        }
        desktopThemes = orderedIds.compactMap { valid[$0] }
        let trimmed = remoteActiveId?.trimmingCharacters(in: .whitespacesAndNewlines)
        desktopActiveThemeId = (trimmed?.isEmpty == false) ? trimmed : nil
    }

    func clearRemoteCatalog() {
        desktopThemes = []
        desktopActiveThemeId = nil
    }

    func exportURL(for config: AnchorThemeConfig) throws -> URL {
        let json = try ThemeSchema.toJsonPretty(config)
        let url = FileManager.default.temporaryDirectory
            .appendingPathComponent("\(config.id).json")
        try json.write(to: url, atomically: true, encoding: .utf8)
        return url
    }
}
