import Foundation

/// The advertisement shape shared by every Anchor v2 endpoint. The protobuf
/// `CapabilityAdvertisement` is generated from the canonical schema; this
/// value type is convenient for transport/session implementations that need to
/// validate a record before decoding it.
public struct AnchorCapabilityDescriptor: Equatable {
    public let name: String
    public let major: UInt32
    public let recordTypeURLs: Set<String>
    public let supportsDatagrams: Bool

    public init(name: String, major: UInt32 = 1, recordTypeURLs: Set<String>, supportsDatagrams: Bool = false) {
        self.name = name
        self.major = major
        self.recordTypeURLs = recordTypeURLs
        self.supportsDatagrams = supportsDatagrams
    }

    public func accepts(typeURL: String) -> Bool { recordTypeURLs.contains(typeURL) }
}

public enum AnchorV2Capabilities {
    public static let all: [AnchorCapabilityDescriptor] = [
        AnchorCapabilityDescriptor(name: AnchorV2.Capability.clipboard, recordTypeURLs: [
            AnchorV2.TypeURL.clipboardPublish, AnchorV2.TypeURL.clipboardClear,
        ]),
        AnchorCapabilityDescriptor(name: AnchorV2.Capability.device, recordTypeURLs: [
            AnchorV2.TypeURL.deviceState, AnchorV2.TypeURL.themeCatalog,
        ]),
        AnchorCapabilityDescriptor(name: AnchorV2.Capability.notifications, recordTypeURLs: [
            AnchorV2.TypeURL.notificationPosted,
            AnchorV2.TypeURL.notificationDismissed, AnchorV2.TypeURL.notificationInvokeAction,
        ]),
        AnchorCapabilityDescriptor(name: AnchorV2.Capability.input, recordTypeURLs: [
            AnchorV2.TypeURL.inputKey, AnchorV2.TypeURL.inputText,
            AnchorV2.TypeURL.inputPointerAbsolute, AnchorV2.TypeURL.inputPointerRelative,
            AnchorV2.TypeURL.inputPointerButton, AnchorV2.TypeURL.inputScroll,
        ]),
        AnchorCapabilityDescriptor(name: AnchorV2.Capability.media, recordTypeURLs: [
            AnchorV2.TypeURL.mediaState, AnchorV2.TypeURL.mediaCommand,
        ]),
        AnchorCapabilityDescriptor(name: AnchorV2.Capability.screen, recordTypeURLs: [
            AnchorV2.TypeURL.screenStart, AnchorV2.TypeURL.screenStop,
            AnchorV2.TypeURL.screenSelectOutput, AnchorV2.TypeURL.screenRequestKeyframe,
            AnchorV2.TypeURL.screenOutputList, AnchorV2.TypeURL.screenStatus,
            AnchorV2.TypeURL.screenFrame,
        ], supportsDatagrams: true),
        AnchorCapabilityDescriptor(name: AnchorV2.Capability.camera, recordTypeURLs: [
            AnchorV2.TypeURL.cameraStart, AnchorV2.TypeURL.cameraStop,
            AnchorV2.TypeURL.cameraStatus, AnchorV2.TypeURL.cameraCodecConfig,
            AnchorV2.TypeURL.cameraKeyframeNeeded, AnchorV2.TypeURL.cameraControl,
            AnchorV2.TypeURL.cameraFrame,
        ], supportsDatagrams: true),
        AnchorCapabilityDescriptor(name: AnchorV2.Capability.files, recordTypeURLs: [
            AnchorV2.TypeURL.fileOffer, AnchorV2.TypeURL.fileDecision,
            AnchorV2.TypeURL.fileContentStart, AnchorV2.TypeURL.fileContent,
            AnchorV2.TypeURL.fileComplete,
        ]),
        AnchorCapabilityDescriptor(name: AnchorV2.Capability.sms, recordTypeURLs: [
            AnchorV2.TypeURL.smsMessage, AnchorV2.TypeURL.smsSend, AnchorV2.TypeURL.smsSendResult,
        ]),
        AnchorCapabilityDescriptor(name: AnchorV2.Capability.commands, recordTypeURLs: [
            AnchorV2.TypeURL.commandRun, AnchorV2.TypeURL.commandList,
            AnchorV2.TypeURL.commandKill, AnchorV2.TypeURL.commandResult,
        ]),
    ]

    public static func descriptor(for name: String, major: UInt32 = 1) -> AnchorCapabilityDescriptor? {
        all.first { $0.name == name && $0.major == major }
    }
}

/// Backward-compatible alias for callers migrating from `AnchorV1Capabilities`.
public typealias AnchorV1Capabilities = AnchorV2Capabilities
