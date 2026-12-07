import SwiftUI

struct SettingsView: View {
    @EnvironmentObject private var themeStore: ThemeStore
    @Environment(\.horizontalSizeClass) private var horizontalSizeClass
    @ObservedObject var viewModel: MainViewModel
    @State private var showShareSheet = false
    @State private var exportURL: URL?

    private var isRegular: Bool { horizontalSizeClass == .regular }
    private var isConnected: Bool { viewModel.connectionState.status == .connected }

    private var statusText: String {
        switch viewModel.connectionState.status {
        case .connected: return "Connected"
        case .connecting: return "Connecting…"
        case .disconnected: return "Disconnected"
        }
    }

    private var endpointText: String {
        let host = viewModel.connectionState.host
        let port = viewModel.connectionState.port
        guard !host.isEmpty else { return "—" }
        guard port > 0 else { return host }
        return host.contains(":") ? "[\(host)]:\(port)" : "\(host):\(port)"
    }

    var body: some View {
        let p = themeStore.palette
        ScrollView {
            VStack(alignment: .leading, spacing: 20) {
                connectionSection
                pairedDevicesSection
                clipboardSection
                inputSection
                aboutSection
            }
            .padding(isRegular ? 24 : 16)
            .frame(maxWidth: 760, alignment: .leading)
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(p.bg)
        .sheet(isPresented: $showShareSheet) {
            if let url = exportURL {
                ShareSheet(items: [url])
            }
        }
    }

    private var connectionSection: some View {
        let p = themeStore.palette
        return VStack(alignment: .leading, spacing: 8) {
            AnchorSectionHeader("Connection")
            AnchorCard(isConnected: isConnected, padding: 14) {
                VStack(alignment: .leading, spacing: 10) {
                    HStack {
                        VStack(alignment: .leading, spacing: 3) {
                            Text(statusText)
                                .font(.system(size: 14, weight: .semibold))
                                .foregroundStyle(isConnected ? p.connected : p.textPrimary)
                            Text(endpointText)
                                .font(.system(size: 12, design: .monospaced))
                                .foregroundStyle(p.textFaint)
                        }
                        Spacer()
                        if viewModel.connectionState.status == .disconnected {
                            AnchorPrimaryButton(title: "Connect") {
                                viewModel.connectToDesktop()
                            }
                        } else if viewModel.connectionState.status == .connected {
                            AnchorSecondaryButton(title: "Disconnect", destructive: true) {
                                viewModel.disconnect()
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

    private var pairedDevicesSection: some View {
        let p = themeStore.palette
        return VStack(alignment: .leading, spacing: 8) {
            AnchorSectionHeader("Paired Desktops")
            if viewModel.pairedDevices.isEmpty {
                AnchorCard(padding: 14) {
                    Text("No paired desktops.")
                        .font(.system(size: 13))
                        .foregroundStyle(p.textFaint)
                }
            } else {
                VStack(spacing: 8) {
                    ForEach(viewModel.pairedDevices) { device in
                        AnchorCard(isConnected: device.isOnline, padding: 14) {
                            HStack(spacing: 12) {
                                VStack(alignment: .leading, spacing: 3) {
                                    Text(device.deviceName)
                                        .font(.system(size: 14, weight: .medium))
                                        .foregroundStyle(p.textPrimary)
                                    Text(device.isOnline ? "Connected" : (device.lastKnownIp ?? "Offline"))
                                        .font(.system(size: 11.5, design: .monospaced))
                                        .foregroundStyle(device.isOnline ? p.connected : p.textFaint)
                                }
                                Spacer()
                                if !device.isOnline, let ip = device.lastKnownIp, !ip.isEmpty {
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

    private var clipboardSection: some View {
        let p = themeStore.palette
        return VStack(alignment: .leading, spacing: 8) {
            AnchorSectionHeader("Clipboard")
            AnchorCard(padding: 14) {
                VStack(alignment: .leading, spacing: 8) {
                    Toggle(isOn: $viewModel.autoSyncClipboard) {
                        Text("Auto-sync to desktop")
                            .font(.system(size: 13.5, weight: .medium))
                            .foregroundStyle(p.textPrimary)
                    }
                    .tint(p.accent)

                    Text("Automatically send copied text and images to the desktop. Desktop to device always works.")
                        .font(.system(size: 12))
                        .foregroundStyle(p.textFaint)
                }
            }
        }
    }

    private var inputSection: some View {
        let p = themeStore.palette
        return VStack(alignment: .leading, spacing: 8) {
            AnchorSectionHeader("Input")
            AnchorCard(padding: 14) {
                VStack(alignment: .leading, spacing: 12) {
                    Toggle(isOn: $viewModel.touchInputOnStream) {
                        Text("Touch input on stream")
                            .font(.system(size: 13.5, weight: .medium))
                            .foregroundStyle(p.textPrimary)
                    }
                    .tint(p.accent)

                    Text("Use touch, Apple Pencil, or trackpad on the display stream to control the desktop pointer.")
                        .font(.system(size: 12))
                        .foregroundStyle(p.textFaint)

                    AnchorDivider()

                    VStack(alignment: .leading, spacing: 6) {
                        HStack {
                            Text("Touchpad sensitivity")
                                .font(.system(size: 13.5, weight: .medium))
                                .foregroundStyle(p.textPrimary)
                            Spacer()
                            Text(String(format: "%.1fx", viewModel.touchpadSensitivity))
                                .font(.system(size: 12, design: .monospaced))
                                .foregroundStyle(p.textMuted)
                        }
                        Slider(value: $viewModel.touchpadSensitivity, in: 0.5...4.0)
                            .tint(p.accent)
                    }
                }
            }
        }
    }

    private var aboutSection: some View {
        VStack(alignment: .leading, spacing: 8) {
            AnchorSectionHeader("About")
            AnchorCard(padding: 14) {
                VStack(spacing: 10) {
                    SettingsRow(
                        label: "Version",
                        value: Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String ?? "1.0"
                    )
                    AnchorDivider()
                    SettingsRow(
                        label: "Build",
                        value: Bundle.main.object(forInfoDictionaryKey: "CFBundleVersion") as? String ?? "1"
                    )
                    AnchorDivider()
                    HStack {
                        Text("Diagnostics")
                            .font(.system(size: 13))
                            .foregroundStyle(themeStore.palette.textFaint)
                        Spacer()
                        AnchorSecondaryButton(title: "Export Logs") {
                            if let url = viewModel.exportLogsURL() {
                                exportURL = url
                                showShareSheet = true
                            }
                        }
                    }
                }
            }
        }
    }
}

private struct SettingsRow: View {
    @EnvironmentObject private var themeStore: ThemeStore
    let label: String
    let value: String

    var body: some View {
        let p = themeStore.palette
        HStack {
            Text(label)
                .font(.system(size: 13))
                .foregroundStyle(p.textFaint)
            Spacer()
            Text(value)
                .font(.system(size: 13, design: .monospaced))
                .foregroundStyle(p.textPrimary)
        }
    }
}

struct ShareSheet: UIViewControllerRepresentable {
    let items: [Any]

    func makeUIViewController(context: Context) -> UIActivityViewController {
        UIActivityViewController(activityItems: items, applicationActivities: nil)
    }

    func updateUIViewController(_ uiViewController: UIActivityViewController, context: Context) {}
}

#if DEBUG
struct SettingsView_Previews: PreviewProvider {
    static var previews: some View {
        SettingsView(
            viewModel: .previewConnected(
                clipboardHistory: ClipboardHistoryEntry.previewSamples
            )
        )
        .environmentObject(ThemeStore.shared)
        .preferredColorScheme(.dark)
    }
}
#endif
