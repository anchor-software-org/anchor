import SwiftUI

/// Pairing request sheet — sharp 0pt Nord Slate verification dialog.
struct PairingDialogView: View {
    @EnvironmentObject private var themeStore: ThemeStore
    @ObservedObject var viewModel: MainViewModel

    private var request: (deviceId: String, deviceName: String, deviceType: String, fingerprint: String)? {
        if case .requested(let id, let name, let type, let fp, _) = viewModel.pairingState {
            return (id, name, type, fp)
        }
        return nil
    }

    var body: some View {
        let p = themeStore.palette
        ScrollView {
            VStack(alignment: .leading, spacing: 18) {
                HStack(spacing: 12) {
                    Image("AnchorLogo")
                        .resizable()
                        .aspectRatio(contentMode: .fit)
                        .frame(width: 28, height: 28)

                    VStack(alignment: .leading, spacing: 2) {
                        Text("Pairing Request")
                            .font(.system(size: 16, weight: .semibold))
                            .foregroundStyle(p.textPrimary)
                        Text("A desktop wants to pair with this device.")
                            .font(.system(size: 12))
                            .foregroundStyle(p.textFaint)
                    }
                    Spacer()
                }

                AnchorDivider()

                if let req = request {
                    AnchorCard(padding: 14) {
                        VStack(alignment: .leading, spacing: 10) {
                            PairingInfoRow(label: "Name", value: req.deviceName)
                            AnchorDivider()
                            PairingInfoRow(label: "Type", value: req.deviceType)
                            AnchorDivider()
                            VStack(alignment: .leading, spacing: 6) {
                                Text("Verification Fingerprint")
                                    .font(.system(size: 11, weight: .semibold))
                                    .foregroundStyle(p.textFaint)
                                Text(req.fingerprint)
                                    .font(.system(size: 12, design: .monospaced))
                                    .foregroundStyle(p.textPrimary)
                                    .fixedSize(horizontal: false, vertical: true)
                                    .padding(10)
                                    .frame(maxWidth: .infinity, alignment: .leading)
                                    .background(p.bg)
                                    .overlay {
                                        Rectangle().stroke(p.border, lineWidth: 1)
                                    }
                            }
                        }
                    }
                }

                Text("Verify this fingerprint matches what is shown on your desktop.")
                    .font(.system(size: 12))
                    .foregroundStyle(p.textFaint)

                HStack(spacing: 10) {
                    AnchorSecondaryButton(title: "Reject", destructive: true, fullWidth: true) {
                        viewModel.respondToPairing(accepted: false)
                    }
                    AnchorPrimaryButton(title: "Accept", fullWidth: true) {
                        viewModel.respondToPairing(accepted: true)
                    }
                }
            }
            .padding(20)
        }
        .background(p.bg)
        .presentationDetents([.medium, .large])
    }
}

private struct PairingInfoRow: View {
    @EnvironmentObject private var themeStore: ThemeStore
    let label: String
    let value: String

    var body: some View {
        let p = themeStore.palette
        HStack {
            Text(label)
                .font(.system(size: 12.5))
                .foregroundStyle(p.textFaint)
            Spacer()
            Text(value)
                .font(.system(size: 13, weight: .medium))
                .foregroundStyle(p.textPrimary)
        }
    }
}

#if DEBUG
struct PairingDialogView_Previews: PreviewProvider {
    static var previews: some View {
        PairingDialogView(viewModel: .previewPairingRequest())
            .environmentObject(ThemeStore.shared)
            .preferredColorScheme(.dark)
    }
}
#endif
