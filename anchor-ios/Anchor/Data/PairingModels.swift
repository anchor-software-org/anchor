import Foundation

struct PairedDeviceDisplay: Identifiable {
    let deviceId: String
    let deviceName: String
    let fingerprint: String
    let pairedAt: String
    let lastSeen: String
    let isOnline: Bool
    let lastKnownIp: String?

    var id: String { deviceId }
}
