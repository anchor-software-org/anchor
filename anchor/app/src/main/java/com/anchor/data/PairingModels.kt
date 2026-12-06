package com.anchor.data

data class PairedDeviceDisplay(
    val deviceId: String,
    val deviceName: String,
    val fingerprint: String,
    val pairedAt: Long,
    val lastSeen: Long,
    val isOnline: Boolean
)
