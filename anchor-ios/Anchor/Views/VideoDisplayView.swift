import SwiftUI
import AVFoundation

/// UIViewRepresentable wrapper for AVSampleBufferDisplayLayer.
/// Reconnects the plugin's display layer on every update so it survives
/// SwiftUI view recreation (screen switches, sidebar toggles, rotation).
struct VideoDisplayView: UIViewRepresentable {
    let videoPlugin: VideoPlugin

    func makeUIView(context: Context) -> VideoLayerView {
        let view = VideoLayerView()
        videoPlugin.bindDisplayLayer(view.displayLayer)
        return view
    }

    func updateUIView(_ uiView: VideoLayerView, context: Context) {
        if videoPlugin.displayLayer !== uiView.displayLayer {
            videoPlugin.bindDisplayLayer(uiView.displayLayer)
        }
    }
}

class VideoLayerView: UIView {
    let displayLayer = AVSampleBufferDisplayLayer()

    override init(frame: CGRect) {
        super.init(frame: frame)
        displayLayer.videoGravity = .resizeAspect
        displayLayer.backgroundColor = UIColor.black.cgColor
        layer.addSublayer(displayLayer)
    }

    required init?(coder: NSCoder) {
        fatalError("init(coder:) not implemented")
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        displayLayer.frame = bounds
    }
}

/// Crisp waiting-for-stream view for Sideboat with tap-to-spin canonical `AnchorLogo`.
struct SideboatWaitingView: View {
    @EnvironmentObject private var themeStore: ThemeStore
    let isConnected: Bool
    let onStartStream: () -> Void
    let onGoToDevices: () -> Void

    var body: some View {
        let p = themeStore.palette
        VStack(spacing: 16) {
            AnchorSpinningLogo(size: 64)

            VStack(spacing: 6) {
                Text(isConnected ? "Waiting for display stream" : "Not connected to Desktop")
                    .font(.system(size: 15, weight: .semibold))
                    .foregroundStyle(p.textPrimary)

                Text(
                    isConnected
                        ? "Start a display session on your desktop or tap Start below."
                        : "Connect to a desktop in Devices to extend or mirror your display."
                )
                .font(.system(size: 12.5))
                .foregroundStyle(p.textFaint)
                .multilineTextAlignment(.center)
                .frame(maxWidth: 340)
            }

            if isConnected {
                AnchorPrimaryButton(title: "Start Stream", systemImage: AnchorIcons.play) {
                    onStartStream()
                }
            } else {
                AnchorSecondaryButton(title: "Open Devices") {
                    onGoToDevices()
                }
            }
        }
        .padding(24)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(p.bg)
    }
}
