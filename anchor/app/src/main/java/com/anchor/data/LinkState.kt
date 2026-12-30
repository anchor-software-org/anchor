package com.anchor.data

data class LinkPath(val host: String, val usb: Boolean)

/** When the phone may connect without being asked. */
enum class AutoConnect { OFF, RECONNECT, ON }

/** Who started an attempt: the user, auto-connect, or a move to another link. */
enum class DialedBy { HAND, AUTO, MOVE }

data class Dial(val path: LinkPath, val deviceId: String?, val by: DialedBy)

sealed interface LinkEvent {
    data class Dialing(val dial: Dial) : LinkEvent

    /** What the connection reports, in order but not always at once. */
    sealed interface Status : LinkEvent
    data object Connecting : Status
    /** [path] is null if the desktop dialled this phone. */
    data class Connected(val deviceId: String?, val path: LinkPath?) : Status
    data object Disconnected : Status
    /** Confirms that a [Stop], [LinkAction.Cancel] or [LinkAction.Switch] closed the old connection. */
    data object Closed : Status

    /** The user pressed Disconnect. The caller closes the connection. */
    data object Stop : LinkEvent
    /** The user is typing an address, pairing or connecting by hand. */
    data object TakeOver : LinkEvent
    data class SetMode(val mode: AutoConnect) : LinkEvent
    /** Reconnecting took too long. */
    data object GiveUp : LinkEvent
    /** Reconnecting found no address worth trying. */
    data object NothingToTry : LinkEvent

    /** The cable was pulled or tethering stopped. [wifi] is each desktop's last Wi-Fi address. */
    data class UsbGone(val wifi: Map<String, String>) : LinkEvent
    data object UsbBack : LinkEvent
    data class Tick(
        val discovered: List<DiscoveredDevice>,
        val wifi: Map<String, String>,
        val idle: Boolean,
        val tethered: Boolean,
        val lastDesktop: String?,
    ) : LinkEvent
}

sealed interface LinkAction {
    /** Drop the current connection or attempt and use this path instead. */
    data class Switch(val path: LinkPath, val deviceId: String) : LinkAction
    /** Connect to this path in a moment, if [LinkState.mayRetry] still allows it. */
    data class Retry(val path: LinkPath, val deviceId: String) : LinkAction
    /** Drop the current attempt. */
    data object Cancel : LinkAction
}

/**
 * Decides when the phone connects by itself and when it moves between USB and
 * Wi-Fi. It has no Android dependencies or hidden state, so LinkStateTest can
 * walk through every state it can reach.
 *
 * - Only the last used desktop is ever connected to without being asked.
 * - Disconnect holds until the next connection, even if the app is reopened.
 * - OFF never connects. RECONNECT retries a connection that dropped, for a
 *   while. ON does too, and also connects when the app opens or the desktop
 *   appears.
 * - A connected phone moves between links in every mode.
 */
data class LinkState(
    val mode: AutoConnect = AutoConnect.ON,
    /** The user pressed Disconnect. */
    val stopped: Boolean = false,
    /** The user is connecting by hand. */
    val takenOver: Boolean = false,
    /** There was a connection to get back, or ON has a reason to make one. */
    val wanted: Boolean = false,
    /** Whether the last desktop was on the network at the last tick. */
    val seen: Boolean = false,
    /** The connected desktop, or null. */
    val deviceId: String? = null,
    /** How it's connected, or null if the desktop dialled this phone. */
    val path: LinkPath? = null,
    val dial: Dial? = null,
    /** What to try once if the current move fails. */
    val fallback: LinkPath? = null,
    /** Set by a move to Wi-Fi, so that one that fails isn't repeated. */
    val triedWifi: Boolean = false,
    /** USB addresses that answered a probe but couldn't be connected to. */
    val failedUsb: Set<String> = emptySet(),
    /** Discovery can still list the desktop for a moment after the cable is pulled. */
    val usbGone: Boolean = false,
    /** Closed connections not confirmed yet. Until then, statuses are about those. */
    val closing: Int = 0,
) {
    val overUsb get() = path?.usb == true

    /** Whether an attempt is running that the user didn't start. */
    val interruptible get() = dial != null && dial.by != DialedBy.HAND

    val mayAutoConnect get() = mode != AutoConnect.OFF && wanted && !stopped && !takenOver && deviceId == null

    /** Whether another [tick] like this one would change nothing: connected, with nothing to move to. */
    fun settledAfter(tick: LinkEvent.Tick) = deviceId != null && tick.discovered.isEmpty() && !tick.tethered

    fun mayRetry(path: LinkPath) = mayDial(path) && !stopped && !takenOver

    fun mayDial(path: LinkPath) = !path.usb || (!usbGone && path.host !in failedUsb)

    fun usable(discovered: List<DiscoveredDevice>) =
        discovered.filter { mayDial(LinkPath(it.ip, it.wired)) }

    fun on(event: LinkEvent): Pair<LinkState, LinkAction?> = when (event) {
        LinkEvent.Closed -> copy(closing = maxOf(0, closing - 1)) to null
        is LinkEvent.Status -> if (closing > 0) this to null else onStatus(event)
        is LinkEvent.Dialing -> copy(dial = event.dial) to null
        LinkEvent.Stop -> cancel().copy(stopped = true) to null
        LinkEvent.TakeOver ->
            if (interruptible) cancel().copy(takenOver = true) to LinkAction.Cancel
            else copy(takenOver = true, wanted = false) to null
        is LinkEvent.SetMode -> setMode(event.mode)
        LinkEvent.GiveUp -> copy(wanted = false) to null
        LinkEvent.NothingToTry -> copy(failedUsb = emptySet()) to null
        is LinkEvent.UsbGone -> leaveUsb(event.wifi)
        LinkEvent.UsbBack -> copy(usbGone = false, failedUsb = emptySet()) to null
        is LinkEvent.Tick -> {
            val visible = event.discovered.any { it.deviceId != null && it.deviceId == event.lastDesktop }
            val appeared = mode == AutoConnect.ON && visible && !seen
            copy(
                seen = visible,
                wanted = wanted || appeared,
                failedUsb = if (event.tethered) failedUsb else emptySet(),
            ).followPreference(event)
        }
    }

    private fun onStatus(status: LinkEvent.Status): Pair<LinkState, LinkAction?> = when (status) {
        LinkEvent.Connecting -> copy(deviceId = null, path = null) to null
        is LinkEvent.Connected -> copy(
            stopped = false,
            takenOver = false,
            wanted = true,
            deviceId = status.deviceId,
            path = status.path,
            dial = null,
            fallback = null,
            triedWifi = triedWifi && status.path?.usb == true,
        ) to null
        LinkEvent.Disconnected -> lost()
        LinkEvent.Closed -> this to null
    }

    private fun offline() = copy(deviceId = null, path = null, dial = null, fallback = null)

    private fun lost(): Pair<LinkState, LinkAction?> {
        // Once Wi-Fi fails too, USB gets another turn.
        val failed = when {
            dial == null -> failedUsb
            dial.path.usb && !usbGone -> failedUsb + dial.path.host
            else -> emptySet()
        }
        val next = offline().copy(failedUsb = failed, wanted = wanted && mode != AutoConnect.OFF)
        val retry = fallback?.takeIf(next::mayRetry)
        return next to dial?.deviceId?.let { desktop -> retry?.let { LinkAction.Retry(it, desktop) } }
    }

    private fun cancel() = offline().copy(wanted = false, closing = closing + 1)

    private fun setMode(mode: AutoConnect): Pair<LinkState, LinkAction?> = when {
        mode == this.mode -> this to null
        mode == AutoConnect.ON -> copy(mode = mode, wanted = true, takenOver = false) to null
        dial?.by == DialedBy.AUTO -> cancel().copy(mode = mode) to LinkAction.Cancel
        else -> copy(mode = mode, wanted = wanted && (deviceId != null || dial?.by == DialedBy.MOVE)) to null
    }

    private fun leaveUsb(wifi: Map<String, String>): Pair<LinkState, LinkAction?> {
        val gone = copy(
            usbGone = true,
            failedUsb = emptySet(),
            // Going back to USB is no use now, so try Wi-Fi twice instead.
            fallback = if (fallback?.usb == true) dial?.path else fallback,
        )
        val desktop = if (overUsb) deviceId else dial?.takeIf { it.path.usb }?.deviceId
        val target = wifi[desktop]?.let { LinkPath(it, usb = false) } ?: return gone to null
        // Redirecting an attempt doesn't change who started it.
        return gone.switch(target, desktop!!, fallback = target, by = dial?.by ?: DialedBy.MOVE)
    }

    private fun followPreference(now: LinkEvent.Tick): Pair<LinkState, LinkAction?> {
        val desktop = deviceId ?: return this to null
        val wifi = now.wifi[desktop]?.let { LinkPath(it, usb = false) }
        if (!overUsb) {
            if (!now.idle) return this to null
            val usb = ReconnectPolicy.usbUpgrade(usable(now.discovered), desktop, path?.host.orEmpty())
                ?: return this to null
            return switch(LinkPath(usb, usb = true), desktop, fallback = path ?: wifi)
        }
        if (!ReconnectPolicy.prefersWifi(now.discovered, desktop)) return copy(triedWifi = false) to null
        if (triedWifi || !now.idle || wifi == null) return this to null
        return copy(triedWifi = true).switch(wifi, desktop, fallback = path)
    }

    private fun switch(
        to: LinkPath, desktop: String, fallback: LinkPath?, by: DialedBy = DialedBy.MOVE,
    ): Pair<LinkState, LinkAction?> =
        copy(
            deviceId = null, path = null, dial = Dial(to, desktop, by), fallback = fallback, closing = closing + 1,
        ) to
            LinkAction.Switch(to, desktop)

    companion object {
        fun opened(mode: AutoConnect, stopped: Boolean) =
            LinkState(mode = mode, stopped = stopped, wanted = mode == AutoConnect.ON)
    }
}
