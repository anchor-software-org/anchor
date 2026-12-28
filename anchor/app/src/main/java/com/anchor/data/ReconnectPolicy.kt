package com.anchor.data

/**
 * Pure decision logic for choosing a single auto-connect/reconnect target.
 *
 * Kept free of Android dependencies so every branch can be unit-tested. The
 * ViewModel feeds it the current mDNS results, the set of saved device IDs, and
 * the last-connected device id/IP, and connects to whatever IP it returns.
 *
 * Policy (highest priority first):
 *  1. The last-connected device, if it's visible on mDNS now → its fresh IP.
 *  2. Otherwise the last-connected device's stored IP (a blind attempt).
 *  3. Otherwise nothing to do. Another saved desktop is never picked.
 */
object ReconnectPolicy {

    /** Which of one desktop's addresses to use, following its link setting. */
    fun preferredPath(paths: List<DiscoveredDevice>): DiscoveredDevice? {
        val usb = paths.firstOrNull { it.wired } ?: return paths.firstOrNull()
        if (usb.preferUsb) return usb
        // mDNS can also find the desktop through the cable.
        return paths.firstOrNull { !it.wired && it.ip != usb.ip } ?: usb
    }

    /** True while USB is the only way found to a desktop that prefers Wi-Fi. */
    fun shouldWaitForWifi(discovered: List<DiscoveredDevice>): Boolean =
        discovered.any { usb ->
            usb.wired && !usb.preferUsb &&
                preferredPath(discovered.filter { it.deviceId == usb.deviceId })?.wired == true
        }

    /** True if the desktop on the cable now asks for Wi-Fi. */
    fun prefersWifi(discovered: List<DiscoveredDevice>, deviceId: String): Boolean =
        discovered.any { it.wired && !it.preferUsb && it.deviceId == deviceId }

    /** The USB address to move a live connection to, or null to stay put. */
    fun usbUpgrade(
        discovered: List<DiscoveredDevice>,
        connectedDeviceId: String?,
        connectedHost: String,
    ): String? = discovered.firstOrNull {
        it.wired && it.preferUsb && it.deviceId != null && it.deviceId == connectedDeviceId
    }?.ip?.takeIf { it != connectedHost }

    /**
     * Select the trusted desktop identity for an address entered manually.
     *
     * A host/IP alone does not carry the desktop identity required for
     * certificate-pinned QUIC. Prefer an exact known address, then the last
     * connected desktop (so a user can enter its alternate LAN or Tailscale
     * address), and finally the sole saved desktop. Returning null means this
     * is a new desktop and must go through the pairing-only flow.
     */
    fun manualAddressDeviceId(
        address: String,
        discovered: List<DiscoveredDevice>,
        savedDeviceLastIps: Map<String, String?>,
        lastConnectedDeviceId: String?,
    ): String? {
        discovered.firstOrNull {
            it.ip == address && it.deviceId != null && it.deviceId in savedDeviceLastIps
        }?.deviceId?.let { return it }

        savedDeviceLastIps.entries.firstOrNull { (_, lastIp) -> lastIp == address }
            ?.key?.let { return it }

        if (lastConnectedDeviceId in savedDeviceLastIps) return lastConnectedDeviceId
        return savedDeviceLastIps.keys.singleOrNull()
    }

    fun pickTarget(
        discovered: List<DiscoveredDevice>,
        savedDeviceIds: Set<String>,
        lastConnectedDeviceId: String?,
        lastConnectedIp: String?
    ): String? {
        // A remembered address is only meaningful while its corresponding
        // desktop is still trusted. Without this guard, unpairing leaves an
        // old address eligible for background retries, which can race a new
        // pairing flow.
        val trustedLastDeviceId = lastConnectedDeviceId?.takeIf { it in savedDeviceIds }

        // 1. Last trusted device, seen on mDNS/wired now → use its fresh
        //    (possibly changed) IP, on the preferred path.
        if (trustedLastDeviceId != null) {
            val matches = discovered.filter {
                it.deviceId == trustedLastDeviceId && it.ip.isNotEmpty()
            }
            preferredPath(matches)?.let { return it.ip }
        }

        // 2. Blind attempt at the last device's stored IP.
        return lastConnectedIp?.takeIf { trustedLastDeviceId != null && it.isNotEmpty() }
    }
}
