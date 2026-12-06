import SwiftUI

struct ClipboardView: View {
    @EnvironmentObject private var themeStore: ThemeStore
    @Environment(\.horizontalSizeClass) private var horizontalSizeClass
    @ObservedObject var clipboardPlugin: ClipboardPlugin

    private var isRegular: Bool { horizontalSizeClass == .regular }

    var body: some View {
        let p = themeStore.palette
        VStack(spacing: 0) {
            // Action bar matching desktop-clipboard.png
            HStack(spacing: 10) {
                Text("Clipboard")
                    .font(.system(size: 14, weight: .semibold))
                    .foregroundStyle(p.textPrimary)

                Spacer()

                AnchorPrimaryButton(title: "Send to Desktop") {
                    clipboardPlugin.sendCurrentClipboard()
                }

                if !clipboardPlugin.history.isEmpty {
                    AnchorSecondaryButton(title: "Clear history") {
                        clipboardPlugin.clearHistory()
                    }
                }
            }
            .padding(.horizontal, isRegular ? 24 : 16)
            .padding(.vertical, 12)
            .background(p.bg)

            AnchorDivider()

            if let notice = clipboardPlugin.notice {
                HStack(spacing: 8) {
                    Text(notice)
                        .font(.system(size: 12))
                        .foregroundStyle(p.warning)
                    Spacer()
                }
                .padding(.horizontal, isRegular ? 24 : 16)
                .padding(.vertical, 8)
                .background(p.surface)
                .overlay(alignment: .bottom) {
                    Rectangle().fill(p.border).frame(height: 1)
                }
            }

            if clipboardPlugin.history.isEmpty {
                Spacer()
                VStack(spacing: 10) {
                    Image("AndroidClipboard")
                        .renderingMode(.template)
                        .resizable()
                        .scaledToFit()
                        .frame(width: 34, height: 34)
                        .foregroundStyle(p.textFaint)
                    Text("No clipboard history yet")
                        .font(.system(size: 14, weight: .medium))
                        .foregroundStyle(p.textPrimary)
                    Text("Copy text on your desktop or tap Send to Desktop.")
                        .font(.system(size: 12))
                        .foregroundStyle(p.textFaint)
                }
                .padding(24)
                Spacer()
            } else {
                ScrollViewReader { proxy in
                    ScrollView {
                        LazyVStack(spacing: 0) {
                            ForEach(clipboardPlugin.history) { entry in
                                ClipboardHistoryCard(
                                    entry: entry,
                                    onCopy: clipboardPlugin.copyToLocalClipboard
                                )
                                .id(entry.id)
                            }
                        }
                        .padding(.horizontal, isRegular ? 24 : 16)
                        .padding(.vertical, 8)
                    }
                    .onChange(of: clipboardPlugin.history.count) {
                        if let first = clipboardPlugin.history.first {
                            withAnimation {
                                proxy.scrollTo(first.id, anchor: .top)
                            }
                        }
                    }
                }
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(p.bg)
    }
}

struct ClipboardHistoryCard: View {
    @EnvironmentObject private var themeStore: ThemeStore
    let entry: ClipboardHistoryEntry
    let onCopy: (ClipboardHistoryEntry) -> Void

    var body: some View {
        let p = themeStore.palette
        VStack(alignment: .leading, spacing: 8) {
            HStack(alignment: .center, spacing: 12) {
                VStack(alignment: .leading, spacing: 4) {
                    if entry.isImage, let imageData = entry.imageData, let uiImage = UIImage(data: imageData) {
                        Image(uiImage: uiImage)
                            .resizable()
                            .aspectRatio(contentMode: .fit)
                            .frame(maxHeight: 180)
                            .clipShape(Rectangle())
                            .overlay {
                                Rectangle().stroke(p.border, lineWidth: 1)
                            }
                    } else if let text = entry.text {
                        Text(text)
                            .font(.system(size: 13))
                            .foregroundStyle(p.textPrimary)
                            .lineLimit(3)
                    }

                    HStack(spacing: 6) {
                        Text(entry.source == "local" ? "Sent" : "Received")
                        Text("·")
                        Text(formatSize(entry.sizeBytes))
                        Text("·")
                        Text(entry.timestamp, style: .time)
                    }
                    .font(.system(size: 11))
                    .foregroundStyle(p.textFaint)
                }

                Spacer(minLength: 8)

                AnchorSecondaryButton(title: "Copy") {
                    onCopy(entry)
                }
            }
        }
        .padding(.vertical, 12)
        .overlay(alignment: .bottom) {
            Rectangle().fill(p.border).frame(height: 1)
        }
        .contentShape(Rectangle())
        .onTapGesture {
            onCopy(entry)
        }
    }

    private func formatSize(_ bytes: Int) -> String {
        if bytes < 1024 { return "\(bytes) B" }
        if bytes < 1024 * 1024 { return "\(bytes / 1024) KB" }
        return String(format: "%.1f MB", Double(bytes) / (1024.0 * 1024.0))
    }
}

#if DEBUG
struct ClipboardView_Previews: PreviewProvider {
    static var previews: some View {
        Group {
            ClipboardView(clipboardPlugin: .preview(history: ClipboardHistoryEntry.previewSamples))
                .environmentObject(ThemeStore.shared)
                .preferredColorScheme(.dark)
                .previewDisplayName("Clipboard Filled")

            ClipboardView(clipboardPlugin: .preview())
                .environmentObject(ThemeStore.shared)
                .preferredColorScheme(.dark)
                .previewDisplayName("Clipboard Empty")
        }
    }
}
#endif
