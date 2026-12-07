import SwiftUI
import MediaPlayer
import AnchorSDK

struct MediaView: View {
    @EnvironmentObject private var themeStore: ThemeStore
    @Environment(\.horizontalSizeClass) private var horizontalSizeClass
    @ObservedObject var mediaPlugin: MediaPlugin
    @State private var scrubPosition: Double?
    @State private var localScrubPosition: Double?

    private var isRegular: Bool { horizontalSizeClass == .regular }

    var body: some View {
        let p = themeStore.palette
        ScrollView {
            VStack(alignment: .leading, spacing: 20) {
                section(title: "Desktop") { desktopCard }
                section(title: "This Device · Apple Music") { localCard }
            }
            .padding(isRegular ? 24 : 16)
            .frame(maxWidth: 820, alignment: .leading)
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(p.bg)
    }

    private func section<Content: View>(title: String, @ViewBuilder content: () -> Content) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            AnchorSectionHeader(title)
            content()
        }
    }

    @ViewBuilder private var desktopCard: some View {
        if !mediaPlugin.isAvailable {
            unavailable("Connect to a desktop with media controls enabled.")
        } else if let state = mediaPlugin.state {
            playbackCard(
                title: state.title,
                artist: state.artist,
                album: state.album,
                playing: state.playing,
                duration: state.durationMilliseconds,
                artwork: mediaPlugin.artwork,
                currentPosition: { mediaPlugin.displayedPositionMilliseconds(at: $0) },
                scrubPosition: $scrubPosition,
                send: mediaPlugin.send
            )
        } else {
            unavailable("Start playback on your desktop to control it here.")
        }
    }

    @ViewBuilder private var localCard: some View {
        switch mediaPlugin.localAuthorization {
        case .notDetermined:
            permissionCard
        case .denied, .restricted:
            unavailable("Apple Music access is disabled in Settings.")
        case .authorized:
            if let state = mediaPlugin.localState {
                playbackCard(
                    title: state.title,
                    artist: state.artist,
                    album: state.album,
                    playing: state.playing,
                    duration: state.durationMilliseconds,
                    artwork: mediaPlugin.localArtwork,
                    currentPosition: { mediaPlugin.localDisplayedPositionMilliseconds(at: $0) },
                    scrubPosition: $localScrubPosition,
                    send: mediaPlugin.sendLocal
                )
            } else {
                unavailable("Nothing is playing in Apple Music on this device.")
            }
        @unknown default:
            unavailable("Apple Music playback is unavailable.")
        }
    }

    private var permissionCard: some View {
        let p = themeStore.palette
        return AnchorCard(padding: 16) {
            HStack(spacing: 14) {
                VStack(alignment: .leading, spacing: 4) {
                    Text("Show local playback")
                        .font(.system(size: 14, weight: .semibold))
                        .foregroundStyle(p.textPrimary)
                    Text("Allow access to playback from Apple Music on this device.")
                        .font(.system(size: 12))
                        .foregroundStyle(p.textFaint)
                }
                Spacer(minLength: 8)
                AnchorPrimaryButton(title: "Allow") {
                    mediaPlugin.requestLocalMediaAccess()
                }
            }
        }
    }

    private func unavailable(_ message: String) -> some View {
        let p = themeStore.palette
        return AnchorCard(padding: 16) {
            HStack(spacing: 12) {
                AnchorIcons.symbol(AnchorIcons.music, size: 20)
                    .frame(width: 22, height: 22)
                    .foregroundStyle(p.textFaint)
                Text(message)
                    .font(.system(size: 13))
                    .foregroundStyle(p.textFaint)
                Spacer(minLength: 0)
            }
        }
    }

    private func artwork(_ image: UIImage?) -> some View {
        let p = themeStore.palette
        return Group {
            if let image {
                Image(uiImage: image)
                    .resizable()
                    .scaledToFill()
            } else {
                ZStack {
                    p.bg
                    AnchorIcons.symbol(AnchorIcons.music, size: 22)
                        .foregroundStyle(p.textFaint)
                }
            }
        }
        .frame(width: 64, height: 64)
        .clipped()
        .clipShape(Rectangle())
        .overlay {
            Rectangle().stroke(p.border, lineWidth: 1)
        }
        .accessibilityHidden(true)
    }

    private func playbackCard(
        title: String,
        artist: String,
        album: String,
        playing: Bool,
        duration: UInt64,
        artwork image: UIImage?,
        currentPosition: @escaping (Date) -> UInt64,
        scrubPosition: Binding<Double?>,
        send: @escaping (AnchorMediaCommand) -> Void
    ) -> some View {
        let p = themeStore.palette
        let subtitle = [artist, album].filter { !$0.isEmpty }.joined(separator: " · ")

        return AnchorCard(isConnected: playing, padding: 16) {
            VStack(alignment: .leading, spacing: 14) {
                if isRegular {
                    HStack(alignment: .center, spacing: 14) {
                        artwork(image)
                        VStack(alignment: .leading, spacing: 4) {
                            Text(title.isEmpty ? "Unknown title" : title)
                                .font(.system(size: 15, weight: .semibold))
                                .foregroundStyle(p.textPrimary)
                                .lineLimit(1)
                            if !subtitle.isEmpty {
                                Text(subtitle)
                                    .font(.system(size: 12.5))
                                    .foregroundStyle(p.textFaint)
                                    .lineLimit(1)
                            }
                        }
                        Spacer(minLength: 12)
                        transportButtons(playing: playing, send: send)
                    }
                } else {
                    HStack(alignment: .center, spacing: 12) {
                        artwork(image)
                        VStack(alignment: .leading, spacing: 4) {
                            Text(title.isEmpty ? "Unknown title" : title)
                                .font(.system(size: 15, weight: .semibold))
                                .foregroundStyle(p.textPrimary)
                                .lineLimit(2)
                            if !subtitle.isEmpty {
                                Text(subtitle)
                                    .font(.system(size: 12))
                                    .foregroundStyle(p.textFaint)
                                    .lineLimit(2)
                            }
                        }
                        Spacer(minLength: 0)
                    }
                }

                if duration > 0 {
                    TimelineView(.periodic(from: .now, by: 0.5)) { context in
                        let current = scrubPosition.wrappedValue ?? Double(currentPosition(context.date))
                        VStack(spacing: 4) {
                            Slider(
                                value: Binding(
                                    get: { current },
                                    set: { scrubPosition.wrappedValue = $0 }
                                ),
                                in: 0...Double(max(1, duration)),
                                onEditingChanged: { editing in
                                    if !editing, let value = scrubPosition.wrappedValue {
                                        send(.seek(positionMilliseconds: UInt64(value)))
                                        scrubPosition.wrappedValue = nil
                                    }
                                }
                            )
                            .tint(p.accent)
                            .accessibilityLabel("Playback position")

                            HStack {
                                Text(formatTime(UInt64(current)))
                                Spacer()
                                Text(formatTime(duration))
                            }
                            .font(.system(size: 11, design: .monospaced))
                            .foregroundStyle(p.textFaint)
                        }
                    }
                }

                if !isRegular {
                    transportButtons(playing: playing, send: send)
                }
            }
        }
    }

    private func transportButtons(
        playing: Bool,
        send: @escaping (AnchorMediaCommand) -> Void
    ) -> some View {
        HStack(spacing: 8) {
            AnchorSecondaryButton(
                title: "Prev",
                systemImage: AnchorIcons.skipPrev,
                fullWidth: !isRegular
            ) {
                send(.previous)
            }
            AnchorPrimaryButton(
                title: playing ? "Pause" : "Play",
                systemImage: playing ? AnchorIcons.pause : AnchorIcons.play,
                fullWidth: !isRegular
            ) {
                send(playing ? .pause : .play)
            }
            AnchorSecondaryButton(
                title: "Next",
                systemImage: AnchorIcons.skipNext,
                fullWidth: !isRegular
            ) {
                send(.next)
            }
        }
    }

    private func formatTime(_ milliseconds: UInt64) -> String {
        let seconds = milliseconds / 1_000
        return String(format: "%d:%02d", seconds / 60, seconds % 60)
    }
}
