import SwiftUI
import AnchorSDK

enum Screen: String, CaseIterable, Identifiable {
    case main
    case sideboat
    case remoteInput
    case clipboard
    case media
    case files
    case notifications
    case commands
    case themes
    case settings

    var id: String { rawValue }

    var title: String {
        switch self {
        case .main: return "Devices"
        case .sideboat: return "Sideboat"
        case .remoteInput: return "Touchpad"
        case .clipboard: return "Clipboard"
        case .media: return "Media"
        case .files: return "Files"
        case .notifications: return "Notifications"
        case .commands: return "Commands"
        case .themes: return "Themes"
        case .settings: return "Settings"
        }
    }

    var assetIcon: String? {
        switch self {
        case .main: return "MaterialComputer"
        case .sideboat: return "AndroidSailboat"
        case .remoteInput: return "AndroidMousePointer"
        case .clipboard: return "AndroidClipboard"
        case .media: return "MaterialMusicNote"
        case .files: return "MaterialFolder"
        case .notifications: return "MaterialNotifications"
        case .commands: return "MaterialTerminal"
        case .themes: return nil
        case .settings: return "MaterialSettings"
        }
    }

    var systemIcon: String {
        switch self {
        case .main: return "desktopcomputer"
        case .sideboat: return "rectangle.on.rectangle"
        case .remoteInput: return "cursorarrow.motionlines"
        case .clipboard: return "doc.on.clipboard"
        case .media: return "music.note"
        case .files: return "folder"
        case .notifications: return "bell"
        case .commands: return "terminal"
        case .themes: return "paintpalette"
        case .settings: return "slider.horizontal.3"
        }
    }
}

private let streamTouchMotionInterval: CFTimeInterval = 1.0 / 30.0
private let streamTouchFlushEpsilon: Float = 0.0001

enum StreamInputMode: String, CaseIterable {
    case pointer = "Pointer"
    case scroll = "Scroll"
    case draw = "Draw"
}

enum DrawerSwipePolicy {
    static let maximumStartX: CGFloat = 32
    static let minimumTravelX: CGFloat = 120
    static let horizontalDominance: CGFloat = 1.5

    static func shouldOpen(start: CGPoint, translation: CGSize) -> Bool {
        guard start.x <= maximumStartX,
              translation.width >= minimumTravelX else { return false }
        return translation.width >= abs(translation.height) * horizontalDominance
    }
}

struct MainTabView: View {
    @EnvironmentObject private var themeStore: ThemeStore
    @Environment(\.horizontalSizeClass) private var horizontalSizeClass

    @StateObject private var viewModel: MainViewModel
    @State private var currentScreen: Screen
    @State private var isFullscreen = false
    @State private var showMoreSheet = false
    @State private var streamInputMode: StreamInputMode = .pointer

    @MainActor
    init() {
        _viewModel = StateObject(wrappedValue: MainViewModel())
        _currentScreen = State(initialValue: .main)
    }

    @MainActor
    init(viewModel: MainViewModel, initialScreen: Screen = .main) {
        _viewModel = StateObject(wrappedValue: viewModel)
        _currentScreen = State(initialValue: initialScreen)
    }

    private var isRegular: Bool { horizontalSizeClass == .regular }
    private var isConnected: Bool { viewModel.connectionState.status == .connected }

    var body: some View {
        let p = themeStore.palette
        ZStack {
            if isFullscreen {
                fullscreenStreamView
            } else if isRegular {
                ipadWorkspace
            } else {
                compactWorkspace
            }
        }
        .background(p.bg.ignoresSafeArea())
        .preferredColorScheme(.dark)
        .sheet(isPresented: Binding(
            get: { if case .requested = viewModel.pairingState { return true }; return false },
            set: { if !$0 { viewModel.respondToPairing(accepted: false) } }
        )) {
            PairingDialogView(viewModel: viewModel)
                .environmentObject(themeStore)
        }
        .sheet(isPresented: $showMoreSheet) {
            CompactMoreSheet(
                currentScreen: currentScreen,
                onSelect: { screen in
                    currentScreen = screen
                    showMoreSheet = false
                }
            )
            .environmentObject(themeStore)
        }
    }

    // MARK: - Fullscreen Stream

    private var fullscreenStreamView: some View {
        ZStack {
            Color.black.ignoresSafeArea()
            VideoDisplayView(videoPlugin: viewModel.videoPlugin)
                .ignoresSafeArea()

            if viewModel.touchInputOnStream {
                FullscreenTouchOverlay(viewModel: viewModel, mode: streamInputMode)
            }

            FullscreenStreamControls(
                videoPlugin: viewModel.videoPlugin,
                latencyMs: viewModel.latencyMs,
                touchInputEnabled: viewModel.touchInputOnStream,
                inputMode: $streamInputMode,
                onExit: { isFullscreen = false }
            )
        }
        .ignoresSafeArea()
        .statusBarHidden(true)
    }

    // MARK: - iPadOS Split Workspace (horizontalSizeClass == .regular)

    private var ipadWorkspace: some View {
        let p = themeStore.palette
        return HStack(spacing: 0) {
            AnchorSidebar(
                viewModel: viewModel,
                currentScreen: currentScreen,
                onSelect: { currentScreen = $0 }
            )
            .frame(width: 232)

            Rectangle()
                .fill(p.border)
                .frame(width: 1)
                .ignoresSafeArea(edges: .vertical)

            VStack(spacing: 0) {
                if currentScreen != .sideboat {
                    workspaceTopBar
                }
                detailContent
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
            }
            .background(p.bg)
        }
    }

    private var workspaceTopBar: some View {
        let p = themeStore.palette
        return HStack(spacing: 12) {
            Text(currentScreen.title)
                .font(.system(size: 16, weight: .semibold))
                .foregroundStyle(p.textPrimary)

            Spacer()

            Text(isConnected ? (viewModel.connectionState.host.isEmpty ? "Connected" : viewModel.connectionState.host) : "Offline")
                .font(.system(size: 11.5, design: .monospaced))
                .foregroundStyle(isConnected ? p.connected : p.textFaint)
        }
        .padding(.horizontal, 24)
        .frame(height: 48)
        .background(p.bg)
        .overlay(alignment: .bottom) {
            Rectangle().fill(p.border).frame(height: 1)
        }
    }

    // MARK: - Compact Workspace (iPhone / Narrow Split View)

    private var compactWorkspace: some View {
        let p = themeStore.palette
        return VStack(spacing: 0) {
            if currentScreen != .sideboat {
                compactTopBar
            }

            detailContent
                .frame(maxWidth: .infinity, maxHeight: .infinity)

            CompactBottomBar(
                currentScreen: currentScreen,
                onSelect: { currentScreen = $0 },
                onMore: { showMoreSheet = true }
            )
        }
        .background(p.bg)
    }

    private var compactTopBar: some View {
        let p = themeStore.palette
        return HStack(spacing: 10) {
            Image("AnchorLogo")
                .resizable()
                .aspectRatio(contentMode: .fit)
                .frame(width: 20, height: 20)

            Text(currentScreen == .main ? "Anchor" : currentScreen.title)
                .font(.system(size: 16, weight: .semibold))
                .foregroundStyle(p.textPrimary)

            Spacer()

            Text(isConnected ? "Connected" : "Offline")
                .font(.system(size: 11, design: .monospaced))
                .foregroundStyle(isConnected ? p.connected : p.textFaint)
        }
        .padding(.horizontal, 16)
        .frame(height: 46)
        .background(p.bg)
        .overlay(alignment: .bottom) {
            Rectangle().fill(p.border).frame(height: 1)
        }
    }

    // MARK: - Detail Screen Router

    @ViewBuilder
    private var detailContent: some View {
        switch currentScreen {
        case .main:
            MainScreen(
                viewModel: viewModel,
                onOpenSideboat: { currentScreen = .sideboat }
            )
        case .sideboat:
            SideboatScreen(
                viewModel: viewModel,
                inputMode: $streamInputMode,
                onFullscreen: { isFullscreen = true },
                onGoToDevices: { currentScreen = .main }
            )
        case .remoteInput:
            TouchpadView(
                inputPlugin: viewModel.inputPlugin,
                videoPlugin: viewModel.videoPlugin,
                sensitivity: viewModel.touchpadSensitivity
            )
        case .clipboard:
            ClipboardView(clipboardPlugin: viewModel.clipboardPlugin)
        case .media:
            MediaView(mediaPlugin: viewModel.mediaPlugin)
        case .files:
            FilesView(filesPlugin: viewModel.filesPlugin)
        case .notifications:
            NotificationsView(notificationPlugin: viewModel.notificationPlugin)
        case .commands:
            CommandsView(commandsPlugin: viewModel.commandsPlugin)
        case .themes:
            ThemesView(isConnected: isConnected)
        case .settings:
            SettingsView(viewModel: viewModel)
        }
    }
}

// MARK: - iPad Left Sidebar

private struct AnchorSidebar: View {
    @EnvironmentObject private var themeStore: ThemeStore
    @ObservedObject var viewModel: MainViewModel
    let currentScreen: Screen
    let onSelect: (Screen) -> Void

    private var isConnected: Bool { viewModel.connectionState.status == .connected }

    var body: some View {
        let p = themeStore.palette
        VStack(alignment: .leading, spacing: 0) {
            // Brand header
            HStack(spacing: 10) {
                AnchorSpinningLogo(size: 24)
                Text("Anchor")
                    .font(.system(size: 16, weight: .semibold))
                    .foregroundStyle(p.textPrimary)
                Spacer()
            }
            .padding(.horizontal, 16)
            .frame(height: 48)
            .overlay(alignment: .bottom) {
                Rectangle().fill(p.border).frame(height: 1)
            }

            // Connection status summary card
            Button {
                onSelect(.main)
            } label: {
                VStack(alignment: .leading, spacing: 3) {
                    Text(isConnected ? (viewModel.connectionState.host.isEmpty ? "Desktop" : viewModel.connectionState.host) : "No desktop")
                        .font(.system(size: 13, weight: .medium))
                        .foregroundStyle(p.textPrimary)
                        .lineLimit(1)
                    Text(isConnected ? "Connected" : (viewModel.connectionState.status == .connecting ? "Connecting…" : "Tap to connect"))
                        .font(.system(size: 11, design: .monospaced))
                        .foregroundStyle(isConnected ? p.connected : p.textFaint)
                }
                .padding(.horizontal, 12)
                .padding(.vertical, 10)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(p.surface)
                .overlay {
                    Rectangle()
                        .stroke(isConnected ? p.connected : p.border, lineWidth: 1)
                }
            }
            .buttonStyle(.plain)
            .padding(12)

            // Navigation items
            ScrollView {
                VStack(alignment: .leading, spacing: 2) {
                    ForEach(Screen.allCases) { screen in
                        SidebarNavItem(
                            screen: screen,
                            isActive: currentScreen == screen
                        ) {
                            onSelect(screen)
                        }
                    }
                }
                .padding(.vertical, 4)
            }

            Spacer(minLength: 0)

            // Footer
            VStack(alignment: .leading, spacing: 2) {
                Text(UIDevice.current.name)
                    .font(.system(size: 11, design: .monospaced))
                    .foregroundStyle(p.textFaint)
                    .lineLimit(1)
            }
            .padding(.horizontal, 16)
            .padding(.vertical, 10)
            .frame(maxWidth: .infinity, alignment: .leading)
            .overlay(alignment: .top) {
                Rectangle().fill(p.border).frame(height: 1)
            }
        }
        .background(p.bg)
    }
}

private struct SidebarNavItem: View {
    @EnvironmentObject private var themeStore: ThemeStore
    let screen: Screen
    let isActive: Bool
    let action: () -> Void

    var body: some View {
        let p = themeStore.palette
        Button(action: action) {
            HStack(spacing: 10) {
                Rectangle()
                    .fill(isActive ? p.accent : Color.clear)
                    .frame(width: 2)

                navIcon
                    .frame(width: 16, height: 16)
                    .foregroundStyle(isActive ? p.accent : p.textFaint)

                Text(screen.title)
                    .font(.system(size: 13, weight: isActive ? .semibold : .regular))
                    .foregroundStyle(isActive ? p.textPrimary : p.textSecondary)

                Spacer()
            }
            .padding(.trailing, 14)
            .frame(height: 36)
            .background(isActive ? p.surface : Color.clear)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
    }

    @ViewBuilder
    private var navIcon: some View {
        if let asset = screen.assetIcon {
            Image(asset)
                .renderingMode(.template)
                .resizable()
                .scaledToFit()
        } else {
            Image(systemName: screen.systemIcon)
                .font(.system(size: 14, weight: .medium))
        }
    }
}

// MARK: - Compact Bottom Bar & More Sheet

private struct CompactBottomBar: View {
    @EnvironmentObject private var themeStore: ThemeStore
    let currentScreen: Screen
    let onSelect: (Screen) -> Void
    let onMore: () -> Void

    private let primaryTabs: [Screen] = [.main, .sideboat, .remoteInput, .clipboard]

    private var isMoreActive: Bool {
        !primaryTabs.contains(currentScreen)
    }

    var body: some View {
        let p = themeStore.palette
        HStack(spacing: 0) {
            ForEach(primaryTabs) { tab in
                compactTabButton(
                    title: tab.title,
                    assetIcon: tab.assetIcon,
                    systemIcon: tab.systemIcon,
                    isActive: currentScreen == tab
                ) {
                    onSelect(tab)
                }
            }

            compactTabButton(
                title: "More",
                assetIcon: nil,
                systemIcon: "square.grid.2x2",
                isActive: isMoreActive,
                action: onMore
            )
        }
        .frame(height: 54)
        .background(p.surface)
        .overlay(alignment: .top) {
            Rectangle().fill(p.border).frame(height: 1)
        }
    }

    private func compactTabButton(
        title: String,
        assetIcon: String?,
        systemIcon: String,
        isActive: Bool,
        action: @escaping () -> Void
    ) -> some View {
        let p = themeStore.palette
        return Button(action: action) {
            VStack(spacing: 4) {
                Rectangle()
                    .fill(isActive ? p.accent : Color.clear)
                    .frame(height: 2)

                Spacer(minLength: 2)

                Group {
                    if let assetIcon {
                        Image(assetIcon)
                            .renderingMode(.template)
                            .resizable()
                            .scaledToFit()
                            .frame(width: 17, height: 17)
                    } else {
                        Image(systemName: systemIcon)
                            .font(.system(size: 15, weight: .medium))
                    }
                }
                .foregroundStyle(isActive ? p.accent : p.textFaint)

                Text(title)
                    .font(.system(size: 10, weight: isActive ? .semibold : .regular))
                    .foregroundStyle(isActive ? p.textPrimary : p.textFaint)
                    .lineLimit(1)

                Spacer(minLength: 4)
            }
            .frame(maxWidth: .infinity)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
    }
}

private struct CompactMoreSheet: View {
    @EnvironmentObject private var themeStore: ThemeStore
    let currentScreen: Screen
    let onSelect: (Screen) -> Void

    private let moreScreens: [Screen] = [.media, .files, .notifications, .commands, .themes, .settings]

    var body: some View {
        let p = themeStore.palette
        VStack(alignment: .leading, spacing: 0) {
            HStack {
                Text("More")
                    .font(.system(size: 15, weight: .semibold))
                    .foregroundStyle(p.textPrimary)
                Spacer()
            }
            .padding(.horizontal, 16)
            .padding(.vertical, 14)

            AnchorDivider()

            ScrollView {
                VStack(spacing: 0) {
                    ForEach(moreScreens) { screen in
                        SidebarNavItem(
                            screen: screen,
                            isActive: currentScreen == screen
                        ) {
                            onSelect(screen)
                        }
                        AnchorDivider()
                    }
                }
            }
        }
        .background(p.bg)
        .presentationDetents([.medium])
    }
}

// MARK: - Devices / Overview Screen

struct MainScreen: View {
    @EnvironmentObject private var themeStore: ThemeStore
    @Environment(\.horizontalSizeClass) private var horizontalSizeClass
    @ObservedObject var viewModel: MainViewModel
    let onOpenSideboat: () -> Void

    private var isRegular: Bool { horizontalSizeClass == .regular }
    private var isConnected: Bool { viewModel.connectionState.status == .connected }

    var body: some View {
        let p = themeStore.palette
        ScrollView {
            VStack(alignment: .leading, spacing: 20) {
                connectionSection
                pairedDevicesSection
                quickSettingsSection
            }
            .padding(isRegular ? 24 : 16)
            .frame(maxWidth: 880, alignment: .leading)
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(p.bg)
    }

    private var connectionSection: some View {
        let p = themeStore.palette
        return VStack(alignment: .leading, spacing: 8) {
            AnchorSectionHeader("Active Connection")

            if isConnected {
                AnchorCard(isConnected: true, padding: 16) {
                    if isRegular {
                        HStack(spacing: 14) {
                            VStack(alignment: .leading, spacing: 4) {
                                Text(viewModel.connectionState.host.isEmpty ? "Desktop" : viewModel.connectionState.host)
                                    .font(.system(size: 15, weight: .semibold))
                                    .foregroundStyle(p.textPrimary)
                                Text(connectedMetaText)
                                    .font(.system(size: 12))
                                    .foregroundStyle(p.textFaint)
                            }
                            Spacer()
                            AnchorPrimaryButton(title: "Open Sideboat") {
                                onOpenSideboat()
                            }
                            AnchorSecondaryButton(title: "Disconnect", destructive: true) {
                                viewModel.disconnect()
                            }
                        }
                    } else {
                        VStack(alignment: .leading, spacing: 12) {
                            VStack(alignment: .leading, spacing: 3) {
                                Text(viewModel.connectionState.host.isEmpty ? "Desktop" : viewModel.connectionState.host)
                                    .font(.system(size: 15, weight: .semibold))
                                    .foregroundStyle(p.textPrimary)
                                Text(connectedMetaText)
                                    .font(.system(size: 12))
                                    .foregroundStyle(p.textFaint)
                            }
                            HStack(spacing: 8) {
                                AnchorPrimaryButton(title: "Open Sideboat", fullWidth: true) {
                                    onOpenSideboat()
                                }
                                AnchorSecondaryButton(title: "Disconnect", destructive: true, fullWidth: true) {
                                    viewModel.disconnect()
                                }
                            }
                        }
                    }
                }
            } else {
                AnchorCard(padding: 16) {
                    VStack(alignment: .leading, spacing: 12) {
                        Text("Connect to Desktop")
                            .font(.system(size: 14, weight: .semibold))
                            .foregroundStyle(p.textPrimary)

                        if isRegular {
                            HStack(spacing: 10) {
                                desktopIpField
                                AnchorPrimaryButton(
                                    title: viewModel.connectionState.status == .connecting ? "Connecting…" : "Connect",
                                    isDisabled: viewModel.connectionState.status == .connecting || viewModel.desktopIp.isEmpty
                                ) {
                                    viewModel.connectToIp(viewModel.desktopIp)
                                }
                            }
                        } else {
                            VStack(spacing: 10) {
                                desktopIpField
                                AnchorPrimaryButton(
                                    title: viewModel.connectionState.status == .connecting ? "Connecting…" : "Connect",
                                    fullWidth: true,
                                    isDisabled: viewModel.connectionState.status == .connecting || viewModel.desktopIp.isEmpty
                                ) {
                                    viewModel.connectToIp(viewModel.desktopIp)
                                }
                            }
                        }

                        if let error = viewModel.connectionState.error {
                            Text(error)
                                .font(.system(size: 12))
                                .foregroundStyle(p.danger)
                        }
                    }
                }
            }
        }
    }

    private var desktopIpField: some View {
        let p = themeStore.palette
        return TextField("Desktop IP address", text: $viewModel.desktopIp)
            .textFieldStyle(.plain)
            .autocorrectionDisabled()
            .textInputAutocapitalization(.never)
            .font(.system(size: 13.5, design: .monospaced))
            .foregroundStyle(p.textPrimary)
            .padding(.horizontal, 10)
            .frame(height: 34)
            .background(p.bg)
            .overlay {
                Rectangle().stroke(p.border, lineWidth: 1)
            }
    }

    private var connectedMetaText: String {
        var parts = ["Connected"]
        if viewModel.videoPlugin.isReceiving, viewModel.videoPlugin.fps > 0 {
            parts.append("\(viewModel.videoPlugin.fps) FPS")
        }
        if viewModel.latencyMs > 0 {
            parts.append("\(viewModel.latencyMs) ms")
        }
        return parts.joined(separator: " · ")
    }

    private var pairedDevicesSection: some View {
        let p = themeStore.palette
        return VStack(alignment: .leading, spacing: 8) {
            AnchorSectionHeader("Paired Devices")
            if viewModel.pairedDevices.isEmpty {
                AnchorCard(padding: 14) {
                    Text("No paired devices yet. Enter your desktop's IP above to pair.")
                        .font(.system(size: 12.5))
                        .foregroundStyle(p.textFaint)
                }
            } else {
                VStack(spacing: 8) {
                    ForEach(viewModel.pairedDevices) { device in
                        AnchorCard(isConnected: device.isOnline, padding: 14) {
                            HStack(spacing: 12) {
                                VStack(alignment: .leading, spacing: 3) {
                                    Text(device.deviceName)
                                        .font(.system(size: 14, weight: .semibold))
                                        .foregroundStyle(p.textPrimary)
                                    Text(
                                        device.isOnline
                                            ? "Connected"
                                            : (device.lastKnownIp ?? "Offline")
                                    )
                                    .font(.system(size: 11.5, design: .monospaced))
                                    .foregroundStyle(device.isOnline ? p.connected : p.textFaint)
                                }
                                Spacer()
                                if device.isOnline {
                                    AnchorSecondaryButton(title: "Open") {
                                        onOpenSideboat()
                                    }
                                    AnchorSecondaryButton(title: "Disconnect") {
                                        viewModel.disconnect()
                                    }
                                } else if let ip = device.lastKnownIp, !ip.isEmpty {
                                    AnchorPrimaryButton(title: "Connect") {
                                        viewModel.connectToIp(ip)
                                    }
                                }
                                AnchorSecondaryButton(title: "Unpair", destructive: true) {
                                    viewModel.unpairDevice(device.deviceId)
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    private var quickSettingsSection: some View {
        let p = themeStore.palette
        return VStack(alignment: .leading, spacing: 8) {
            AnchorSectionHeader("Display Input")
            AnchorCard(padding: 14) {
                Toggle(isOn: $viewModel.touchInputOnStream) {
                    VStack(alignment: .leading, spacing: 2) {
                        Text("Touch input on stream")
                            .font(.system(size: 13.5, weight: .medium))
                            .foregroundStyle(p.textPrimary)
                        Text("Control desktop pointer with touch, Apple Pencil, or trackpad on Sideboat.")
                            .font(.system(size: 12))
                            .foregroundStyle(p.textFaint)
                    }
                }
                .tint(p.accent)
            }
        }
    }
}

// MARK: - Sideboat Screen (Low-Latency Display Surface)

struct SideboatScreen: View {
    @ObservedObject var viewModel: MainViewModel
    @Binding var inputMode: StreamInputMode
    let onFullscreen: () -> Void
    let onGoToDevices: () -> Void

    var body: some View {
        SideboatStreamSurface(
            viewModel: viewModel,
            videoPlugin: viewModel.videoPlugin,
            connectionStatus: viewModel.connectionState.status,
            latencyMs: viewModel.latencyMs,
            inputMode: $inputMode,
            onFullscreen: onFullscreen,
            onGoToDevices: onGoToDevices
        )
        .onAppear {
            viewModel.ensureAutoConnect()
        }
    }
}

private struct SideboatStreamSurface: View {
    @EnvironmentObject private var themeStore: ThemeStore
    let viewModel: MainViewModel
    @ObservedObject var videoPlugin: VideoPlugin
    let connectionStatus: ConnectionStatus
    let latencyMs: Int
    @Binding var inputMode: StreamInputMode
    let onFullscreen: () -> Void
    let onGoToDevices: () -> Void

    private var isConnected: Bool { connectionStatus == .connected }

    var body: some View {
        let p = themeStore.palette
        VStack(spacing: 0) {
            header

            AnchorDivider()

            ZStack {
                Color.black

                VideoDisplayView(videoPlugin: videoPlugin)

                if videoPlugin.isReceiving && viewModel.touchInputOnStream {
                    FullscreenTouchOverlay(viewModel: viewModel, mode: inputMode)
                }

                if !videoPlugin.isReceiving {
                    SideboatWaitingView(
                        isConnected: isConnected,
                        onStartStream: { videoPlugin.startStream() },
                        onGoToDevices: onGoToDevices
                    )
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
        .background(p.bg)
    }

    private var header: some View {
        let p = themeStore.palette
        return HStack(spacing: 10) {
            Text("Sideboat")
                .font(.system(size: 15, weight: .semibold))
                .foregroundStyle(p.textPrimary)

            if !videoPlugin.availableOutputs.isEmpty {
                StreamOutputPicker(videoPlugin: videoPlugin, compact: false)
            }

            Spacer(minLength: 8)

            if videoPlugin.isReceiving {
                StreamMetrics(videoPlugin: videoPlugin, latencyMs: latencyMs)

                if viewModel.touchInputOnStream {
                    StreamInputModePicker(inputMode: $inputMode)
                }

                AnchorSecondaryButton(title: "Stop", destructive: true) {
                    videoPlugin.stopStream()
                }

                AnchorSecondaryButton(title: "Fullscreen", systemImage: "arrow.up.left.and.arrow.down.right") {
                    onFullscreen()
                }
            } else if isConnected {
                AnchorPrimaryButton(title: "Start", systemImage: "play.fill") {
                    videoPlugin.startStream()
                }
            }
        }
        .padding(.horizontal, 16)
        .frame(height: 48)
        .background(p.bg)
    }
}

private struct FullscreenStreamControls: View {
    @EnvironmentObject private var themeStore: ThemeStore
    @ObservedObject var videoPlugin: VideoPlugin
    let latencyMs: Int
    let touchInputEnabled: Bool
    @Binding var inputMode: StreamInputMode
    let onExit: () -> Void

    var body: some View {
        let p = themeStore.palette
        VStack(spacing: 0) {
            HStack(spacing: 10) {
                Button(action: onExit) {
                    Image(systemName: "xmark")
                        .font(.system(size: 13, weight: .semibold))
                        .foregroundStyle(p.textPrimary)
                        .frame(width: 34, height: 34)
                        .background(p.bg.opacity(0.88))
                        .overlay {
                            Rectangle().stroke(p.border, lineWidth: 1)
                        }
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)

                if videoPlugin.availableOutputs.count > 1 {
                    StreamOutputPicker(videoPlugin: videoPlugin, compact: true)
                }

                Spacer(minLength: 12)

                if videoPlugin.isReceiving, videoPlugin.fps > 0 {
                    StreamMetrics(videoPlugin: videoPlugin, latencyMs: latencyMs)
                        .padding(.horizontal, 10)
                        .frame(height: 34)
                        .background(p.bg.opacity(0.88))
                        .overlay {
                            Rectangle().stroke(p.border, lineWidth: 1)
                        }
                }

                if touchInputEnabled {
                    StreamInputModePicker(inputMode: $inputMode)
                }
            }
            .padding(.horizontal, 12)
            .padding(.top, 16)

            Spacer()
        }
    }
}

private struct StreamInputModePicker: View {
    @EnvironmentObject private var themeStore: ThemeStore
    @Binding var inputMode: StreamInputMode

    var body: some View {
        let p = themeStore.palette
        Menu {
            ForEach(StreamInputMode.allCases, id: \.self) { mode in
                Button {
                    inputMode = mode
                } label: {
                    if inputMode == mode {
                        Label(mode.rawValue, systemImage: "checkmark")
                    } else {
                        Text(mode.rawValue)
                    }
                }
            }
        } label: {
            HStack(spacing: 5) {
                Text(inputMode.rawValue)
                Image(systemName: "chevron.down")
                    .font(.system(size: 9, weight: .semibold))
            }
            .font(.system(size: 12, weight: .medium))
            .foregroundStyle(p.textSecondary)
            .padding(.horizontal, 10)
            .frame(height: 34)
            .background(p.bg.opacity(0.92))
            .overlay {
                Rectangle().stroke(p.border, lineWidth: 1)
            }
            .contentShape(Rectangle())
        }
        .accessibilityLabel("Stream input mode, \(inputMode.rawValue)")
    }
}

private struct StreamOutputPicker: View {
    @EnvironmentObject private var themeStore: ThemeStore
    @ObservedObject var videoPlugin: VideoPlugin
    let compact: Bool
    @State private var isPresentingOutputPicker = false

    private var selectedName: String {
        videoPlugin.availableOutputs.first(where: { $0.id == videoPlugin.selectedOutputID })?.name
            ?? videoPlugin.availableOutputs.first?.name
            ?? "Choose display"
    }

    var body: some View {
        let p = themeStore.palette
        Button {
            isPresentingOutputPicker = true
        } label: {
            HStack(spacing: 5) {
                Image(systemName: "display")
                if !compact {
                    Text(selectedName).lineLimit(1)
                }
                Image(systemName: "chevron.down")
                    .font(.system(size: 9, weight: .semibold))
            }
            .font(.system(size: 12, weight: .medium))
            .foregroundStyle(p.textSecondary)
            .padding(.horizontal, 10)
            .frame(height: 34)
            .background(p.bg.opacity(0.92))
            .overlay {
                Rectangle().stroke(p.border, lineWidth: 1)
            }
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityLabel("Stream display, \(selectedName)")
        .confirmationDialog(
            "Choose display",
            isPresented: $isPresentingOutputPicker,
            titleVisibility: .visible
        ) {
            ForEach(videoPlugin.availableOutputs) { output in
                Button {
                    videoPlugin.selectOutput(output.id)
                } label: {
                    if output.id == videoPlugin.selectedOutputID {
                        Label(output.name, systemImage: "checkmark")
                    } else {
                        Text(output.name)
                    }
                }
            }
        }
    }
}

private struct StreamMetrics: View {
    @EnvironmentObject private var themeStore: ThemeStore
    @ObservedObject var videoPlugin: VideoPlugin
    let latencyMs: Int

    var body: some View {
        let p = themeStore.palette
        Group {
            if videoPlugin.isReceiving, videoPlugin.fps > 0 {
                HStack(spacing: 6) {
                    Text("\(videoPlugin.fps) FPS")
                    if latencyMs > 0 {
                        Text("·")
                            .foregroundStyle(p.textFaint)
                        Text("\(latencyMs) ms")
                    }
                }
            }
        }
        .font(.system(size: 11.5, weight: .medium, design: .monospaced))
        .foregroundStyle(p.textMuted)
    }
}

// MARK: - Fullscreen Touch / Apple Pencil / Trackpad Overlay

struct FullscreenTouchOverlay: UIViewRepresentable {
    let viewModel: MainViewModel
    let mode: StreamInputMode

    func makeUIView(context: Context) -> FullscreenTouchUIView {
        let view = FullscreenTouchUIView()
        view.inputPlugin = viewModel.inputPlugin
        view.videoPlugin = viewModel.videoPlugin
        view.selectedOutputName = viewModel.videoPlugin.selectedOutputName
        view.mode = mode
        view.backgroundColor = .clear
        return view
    }

    func updateUIView(_ uiView: FullscreenTouchUIView, context: Context) {
        uiView.inputPlugin = viewModel.inputPlugin
        uiView.videoPlugin = viewModel.videoPlugin
        uiView.selectedOutputName = viewModel.videoPlugin.selectedOutputName
        uiView.updateMode(mode)
    }
}

class FullscreenTouchUIView: UIView {
    var inputPlugin: InputPlugin!
    var videoPlugin: VideoPlugin!
    var selectedOutputName: String?
    var mode: StreamInputMode = .pointer
    private var downTime: TimeInterval = 0
    private var dragging = false
    private var prevTouch: CGPoint?
    private var lastMotionSendTime: CFTimeInterval = 0
    private var lastSentPoint: (Float, Float)?
    private var latestPoint: (Float, Float)?
    private var touchInProgress = false
    private var ignoreCurrentTouch = false
    private var buttonIsDown = false
    private var ignoreNextHoverEvent = false
    private var hoverSuppressedUntil: CFTimeInterval = 0

    override init(frame: CGRect) {
        super.init(frame: frame)
        installHoverRecognizers()
    }

    required init?(coder: NSCoder) {
        super.init(coder: coder)
        installHoverRecognizers()
    }

    func updateMode(_ newMode: StreamInputMode) {
        if mode != newMode {
            releasePressedButton(reason: "mode_change", force: true)
            resetTouchState()
            mode = newMode
        }
    }

    override func willMove(toWindow newWindow: UIWindow?) {
        if newWindow == nil {
            releasePressedButton(reason: "overlay_removed", force: true)
            resetTouchState()
        }
        super.willMove(toWindow: newWindow)
    }

    private func releasePressedButton(reason: String, force: Bool = false) {
        guard inputPlugin != nil, force || buttonIsDown else { return }
        NSLog("[anchor] [input] button_release reason=%@ forced=%d", reason, force ? 1 : 0)
        inputPlugin.sendButton(pressed: false)
        buttonIsDown = false
    }

    private func installHoverRecognizers() {
        let hover = UIHoverGestureRecognizer(target: self, action: #selector(handleHover(_:)))
        hover.allowedTouchTypes = [
            NSNumber(value: UITouch.TouchType.pencil.rawValue),
            NSNumber(value: UITouch.TouchType.indirectPointer.rawValue),
        ]
        addGestureRecognizer(hover)
    }

    @objc private func handleHover(_ recognizer: UIHoverGestureRecognizer) {
        guard inputPlugin != nil, mode != .scroll, !touchInProgress else { return }
        if CACurrentMediaTime() < hoverSuppressedUntil {
            return
        }
        if ignoreNextHoverEvent {
            ignoreNextHoverEvent = false
            return
        }

        switch recognizer.state {
        case .began, .changed:
            let pos = recognizer.location(in: self)
            guard let (nx, ny) = mapToStream(pos) else { return }
            sendMappedMotion(x: nx, y: ny)
        default:
            break
        }
    }

    private func mapToStream(_ pos: CGPoint) -> (Float, Float)? {
        guard let point = AnchorAspectFitCoordinates.mapIfInside(
            x: Double(pos.x),
            y: Double(pos.y),
            viewWidth: Double(bounds.width),
            viewHeight: Double(bounds.height),
            streamWidth: Double(videoPlugin.streamWidth),
            streamHeight: Double(videoPlugin.streamHeight)
        ) else { return nil }
        return (Float(point.x), Float(point.y))
    }

    override func touchesBegan(_ touches: Set<UITouch>, with event: UIEvent?) {
        guard let touch = touches.first else { return }
        let pos = touch.location(in: self)
        downTime = CACurrentMediaTime()
        dragging = false
        prevTouch = pos
        touchInProgress = true
        ignoreCurrentTouch = false
        buttonIsDown = false
        lastMotionSendTime = downTime

        switch mode {
        case .pointer:
            guard let (nx, ny) = mapToStream(pos) else {
                ignoreCurrentTouch = true
                touchInProgress = false
                return
            }
            lastSentPoint = (nx, ny)
            latestPoint = (nx, ny)
            sendMappedMotion(x: nx, y: ny)
        case .scroll:
            lastSentPoint = nil
            latestPoint = nil
        case .draw:
            guard let (nx, ny) = mapToStream(pos) else {
                ignoreCurrentTouch = true
                touchInProgress = false
                return
            }
            lastSentPoint = (nx, ny)
            latestPoint = (nx, ny)
            sendMappedMotion(x: nx, y: ny)
            inputPlugin.sendButton(pressed: true)
            buttonIsDown = true
        }
    }

    override func touchesMoved(_ touches: Set<UITouch>, with event: UIEvent?) {
        guard let touch = touches.first, let prev = prevTouch else { return }
        guard !ignoreCurrentTouch else { return }
        let pos = touch.location(in: self)

        switch mode {
        case .pointer:
            guard let (nx, ny) = mapToStream(pos) else {
                releasePressedButton(reason: "left_video")
                ignoreCurrentTouch = true
                return
            }
            latestPoint = (nx, ny)
            let now = CACurrentMediaTime()
            if now - lastMotionSendTime >= streamTouchMotionInterval {
                sendMappedMotion(x: nx, y: ny)
                lastSentPoint = (nx, ny)
                lastMotionSendTime = now
            }
            if !dragging && CACurrentMediaTime() - downTime > 0.3 {
                dragging = true
                inputPlugin.sendButton(pressed: true)
                buttonIsDown = true
            }
        case .scroll:
            let dy = Float(pos.y - prev.y)
            let dx = Float(pos.x - prev.x)
            if abs(dy) > abs(dx) {
                inputPlugin.sendAxis(axis: InputPlugin.AXIS_VERTICAL, value: dy * 0.5)
            } else if abs(dx) > 2 {
                inputPlugin.sendAxis(axis: InputPlugin.AXIS_HORIZONTAL, value: dx * 0.5)
            }
        case .draw:
            guard let (nx, ny) = mapToStream(pos) else {
                releasePressedButton(reason: "left_video")
                ignoreCurrentTouch = true
                return
            }
            sendMappedMotion(x: nx, y: ny)
        }
        prevTouch = pos
    }

    private func flushLatestPointIfNeeded() {
        guard let latest = latestPoint else { return }
        guard let lastSent = lastSentPoint else {
            sendMappedMotion(x: latest.0, y: latest.1)
            lastSentPoint = latest
            return
        }
        if abs(latest.0 - lastSent.0) > streamTouchFlushEpsilon || abs(latest.1 - lastSent.1) > streamTouchFlushEpsilon {
            sendMappedMotion(x: latest.0, y: latest.1)
            lastSentPoint = latest
        }
    }

    override func touchesEnded(_ touches: Set<UITouch>, with event: UIEvent?) {
        let elapsed = CACurrentMediaTime() - downTime

        if ignoreCurrentTouch {
            resetTouchState()
            return
        }

        switch mode {
        case .pointer:
            if dragging {
                flushLatestPointIfNeeded()
                releasePressedButton(reason: "drag_end")
            } else if elapsed < 0.2 {
                inputPlugin.sendButton(pressed: true)
                inputPlugin.sendButton(pressed: false)
            }
        case .scroll:
            break
        case .draw:
            releasePressedButton(reason: "draw_end")
        }
        resetTouchState()
    }

    private func resetTouchState() {
        touchInProgress = false
        ignoreNextHoverEvent = true
        hoverSuppressedUntil = CACurrentMediaTime() + 0.01
        dragging = false
        ignoreCurrentTouch = false
        prevTouch = nil
        lastSentPoint = nil
        latestPoint = nil
    }

    private func sendMappedMotion(x: Float, y: Float) {
        guard let selectedOutputName else {
            NSLog("[anchor] [input] dropping mapped motion without selected output")
            return
        }
        inputPlugin.sendMotionAbsolute(x: x, y: y, outputName: selectedOutputName)
    }

    override func touchesCancelled(_ touches: Set<UITouch>, with event: UIEvent?) {
        releasePressedButton(reason: "touch_cancelled", force: true)
        resetTouchState()
    }
}

#if DEBUG
struct MainTabView_Previews: PreviewProvider {
    static var previews: some View {
        Group {
            MainTabView(viewModel: .previewConnected(), initialScreen: .main)
                .environmentObject(ThemeStore.shared)
                .preferredColorScheme(.dark)
                .previewDisplayName("Workspace Connected")

            MainTabView(viewModel: .previewDisconnected(), initialScreen: .main)
                .environmentObject(ThemeStore.shared)
                .preferredColorScheme(.dark)
                .previewDisplayName("Workspace Disconnected")

            MainTabView(viewModel: .previewConnected(), initialScreen: .sideboat)
                .environmentObject(ThemeStore.shared)
                .preferredColorScheme(.dark)
                .previewDisplayName("Sideboat")
        }
    }
}
#endif
