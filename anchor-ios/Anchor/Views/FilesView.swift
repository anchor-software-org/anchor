import SwiftUI
import UniformTypeIdentifiers

struct FilesView: View {
    @EnvironmentObject private var themeStore: ThemeStore
    @Environment(\.horizontalSizeClass) private var horizontalSizeClass
    @ObservedObject var filesPlugin: FilesPlugin
    @State private var showingImporter = false

    private var isRegular: Bool { horizontalSizeClass == .regular }

    var body: some View {
        let p = themeStore.palette
        VStack(spacing: 0) {
            HStack(spacing: 10) {
                VStack(alignment: .leading, spacing: 2) {
                    Text("File Transfers")
                        .font(.system(size: 14, weight: .semibold))
                        .foregroundStyle(p.textPrimary)
                    Text(filesPlugin.isAvailable ? "Connected to desktop" : "Connect to a desktop to send files")
                        .font(.system(size: 11.5))
                        .foregroundStyle(p.textFaint)
                }

                Spacer()

                if !filesPlugin.transfers.isEmpty {
                    AnchorSecondaryButton(title: "Clear completed") {
                        filesPlugin.clearCompleted()
                    }
                }

                AnchorPrimaryButton(
                    title: "Send file",
                    systemImage: "plus",
                    isDisabled: !filesPlugin.isAvailable
                ) {
                    showingImporter = true
                }
            }
            .padding(.horizontal, isRegular ? 24 : 16)
            .padding(.vertical, 12)
            .background(p.bg)

            AnchorDivider()

            if filesPlugin.transfers.isEmpty {
                Spacer()
                VStack(spacing: 10) {
                    Image("MaterialFolder")
                        .renderingMode(.template)
                        .resizable()
                        .scaledToFit()
                        .frame(width: 34, height: 34)
                        .foregroundStyle(p.textFaint)
                    Text("No file transfers")
                        .font(.system(size: 14, weight: .medium))
                        .foregroundStyle(p.textPrimary)
                    Text("Send a file here, or drop one into the desktop's Anchor folder.")
                        .font(.system(size: 12))
                        .foregroundStyle(p.textFaint)
                        .multilineTextAlignment(.center)
                }
                .padding(24)
                Spacer()
            } else {
                ScrollView {
                    LazyVStack(spacing: 0) {
                        ForEach(filesPlugin.transfers) { transfer in
                            FileTransferRow(transfer: transfer)
                        }
                    }
                    .padding(.horizontal, isRegular ? 24 : 16)
                    .padding(.vertical, 8)
                }
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(p.bg)
        .fileImporter(
            isPresented: $showingImporter,
            allowedContentTypes: [.item],
            allowsMultipleSelection: false
        ) { result in
            guard case .success(let urls) = result, let url = urls.first else { return }
            filesPlugin.send(url)
        }
    }
}

private struct FileTransferRow: View {
    @EnvironmentObject private var themeStore: ThemeStore
    let transfer: FileTransferEntry

    private var fraction: Double {
        guard transfer.totalBytes > 0 else { return 0 }
        return min(1, Double(transfer.transferredBytes) / Double(transfer.totalBytes))
    }

    private var statusText: String {
        switch transfer.status {
        case .transferring:
            return transfer.direction == .sent ? "Sending" : "Receiving"
        case .completed:
            return transfer.direction == .sent ? "Sent" : "Received"
        case .failed(let message):
            return message
        }
    }

    private var statusColor: Color {
        let p = themeStore.palette
        switch transfer.status {
        case .transferring: return p.accent
        case .completed: return p.connected
        case .failed: return p.danger
        }
    }

    var body: some View {
        let p = themeStore.palette
        HStack(spacing: 12) {
            Image("MaterialFolder")
                .renderingMode(.template)
                .resizable()
                .scaledToFit()
                .frame(width: 20, height: 20)
                .foregroundStyle(p.textFaint)

            VStack(alignment: .leading, spacing: 5) {
                Text(transfer.name)
                    .font(.system(size: 13.5, weight: .medium))
                    .foregroundStyle(p.textPrimary)
                    .lineLimit(1)

                HStack(spacing: 6) {
                    Text(statusText)
                        .foregroundStyle(statusColor)
                    Text("·")
                        .foregroundStyle(p.textFaint)
                    Text(ByteCountFormatter.string(fromByteCount: Int64(transfer.totalBytes), countStyle: .file))
                        .foregroundStyle(p.textFaint)
                }
                .font(.system(size: 11.5))

                if case .transferring = transfer.status {
                    GeometryReader { geo in
                        ZStack(alignment: .leading) {
                            Rectangle().fill(p.border)
                            Rectangle()
                                .fill(p.accent)
                                .frame(width: geo.size.width * fraction)
                        }
                    }
                    .frame(height: 3)
                }
            }

            Spacer(minLength: 8)

            if case .completed = transfer.status, let url = transfer.localURL {
                ShareLink(item: url) {
                    Text("Share")
                        .font(.system(size: 12, weight: .medium))
                        .foregroundStyle(p.textSecondary)
                        .padding(.horizontal, 11)
                        .frame(height: 32)
                        .background(p.bg)
                        .overlay {
                            Rectangle().stroke(p.border, lineWidth: 1)
                        }
                }
                .buttonStyle(.plain)
            }
        }
        .padding(.vertical, 12)
        .overlay(alignment: .bottom) {
            Rectangle().fill(p.border).frame(height: 1)
        }
    }
}
