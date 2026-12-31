package com.anchor.presentation

import com.anchor.plugin.StreamQuality
import androidx.compose.ui.graphics.toArgb

import android.app.Application
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.os.BatteryManager
import android.util.Log
import com.anchor.R
import androidx.lifecycle.AndroidViewModel
import androidx.lifecycle.viewModelScope
import com.anchor.core.AnchorEvent
import com.anchor.core.AnchorMessage
import com.anchor.core.AnchorTarget
import com.anchor.data.AutoConnect
import com.anchor.data.ConnectionStatus
import com.anchor.data.DeviceListEntry
import com.anchor.data.Dial
import com.anchor.data.DialedBy
import com.anchor.data.LinkAction
import com.anchor.data.LinkEvent
import com.anchor.data.LinkPath
import com.anchor.data.LinkState
import com.anchor.data.MdnsDiscovery
import com.anchor.data.PairedDeviceDisplay
import com.anchor.data.ReconnectPolicy
import com.anchor.data.TrustedDeviceEntry
import com.anchor.data.TrustedStore
import com.anchor.data.WiredDiscovery
import com.anchor.AnchorApplication
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.SharingStarted
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.stateIn
import kotlinx.coroutines.launch
import kotlinx.coroutines.withTimeoutOrNull
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive


/** Sent whenever tethering starts or stops. Android has no public name for it. */
private const val TETHER_STATE_CHANGED = "android.net.conn.TETHER_STATE_CHANGED"

/** Milliseconds from the end of one attempt to the next. They stop after about two minutes. */
private val RECONNECT_WAITS = listOf<Long>(300, 300, 500, 500, 1_000, 1_000, 2_000, 3_000, 5_000, 10_000, 15_000, 20_000, 30_000)

class MainViewModel(application: Application) : AndroidViewModel(application) {

    // All plugins and broker are Application-scoped singletons.
    // They survive ViewModel destruction (task swipe from recents).
    private val app = application as AnchorApplication
    private val broker = app.broker
    private val trustedStore = app.trustedStore

    val videoPlugin = app.videoPlugin
    val inputPlugin = app.inputPlugin
    private val networkPlugin = app.networkPlugin
    val notificationPlugin = app.notificationPlugin
    val clipboardPlugin = app.clipboardPlugin
    val fileTransferPlugin = app.fileTransferPlugin
    val cameraPlugin = app.cameraPlugin
    val audioPlugin = app.audioPlugin
    val mediaPlugin = app.mediaPlugin
    val commandsPlugin = app.commandsPlugin
    val extensionsPlugin = app.extensionsPlugin
    val themeStore = app.themeStore

    fun syncThemesToDesktop(applyOnDesktop: Boolean = false): Boolean {
        val (items, activeId) = themeStore.buildOutboundCatalog()
        return networkPlugin.sendThemeCatalog(items, if (applyOnDesktop) activeId else "")
    }

    // Persisted connection IP
    private val prefs = application.getSharedPreferences("anchor_prefs", android.content.Context.MODE_PRIVATE)
    private val _desktopIp = MutableStateFlow(
        prefs.getString("desktop_ip", "127.0.0.1")?.takeIf { it.isNotBlank() } ?: "127.0.0.1"
    )
    val desktopIp = _desktopIp.asStateFlow()

    fun setDesktopIp(ip: String) {
        if (ip != _desktopIp.value) {
            onLink(LinkEvent.TakeOver)
        }
        _desktopIp.value = ip
        prefs.edit().putString("desktop_ip", ip).apply()
    }

    // Touch input on video stream — toggled in Settings
    val touchInputOnStream = MutableStateFlow(prefs.getBoolean("touch_input_on_stream", true))
    fun setTouchInputOnStream(enabled: Boolean) {
        touchInputOnStream.value = enabled
        prefs.edit().putBoolean("touch_input_on_stream", enabled).apply()
    }

    fun setStreamQuality(quality: StreamQuality) {
        prefs.edit().putString("stream_quality", quality.name).apply()
        videoPlugin.setQuality(quality)
    }

    // Touchpad sensitivity (0.5 = slow, 1.5 = default, 3.0 = fast)
    val touchpadSensitivity = MutableStateFlow(prefs.getFloat("touchpad_sensitivity", 1.5f))
    fun setTouchpadSensitivity(value: Float) {
        touchpadSensitivity.value = value
        prefs.edit().putFloat("touchpad_sensitivity", value).apply()
    }

    // How far the PC scrolls for what the fingers do on a streamed screen. 1 follows them.
    val scrollSpeed = MutableStateFlow(prefs.getFloat("scroll_speed", 1f))
    fun setScrollSpeed(value: Float) {
        scrollSpeed.value = value
        prefs.edit().putFloat("scroll_speed", value).apply()
    }

    // Haptic feedback on input surfaces (clicks + scroll detents)
    val hapticsEnabled = MutableStateFlow(prefs.getBoolean("haptics_enabled", true))
    fun setHapticsEnabled(enabled: Boolean) {
        hapticsEnabled.value = enabled
        prefs.edit().putBoolean("haptics_enabled", enabled).apply()
    }

    // Sideboat input mode: false = absolute (finger → cursor coord),
    // true = touchpad (relative drag, cursor doesn't track finger position).
    val sideboatTouchpadMode = MutableStateFlow(prefs.getBoolean("sideboat_touchpad_mode", false))
    fun setSideboatTouchpadMode(enabled: Boolean) {
        sideboatTouchpadMode.value = enabled
        prefs.edit().putBoolean("sideboat_touchpad_mode", enabled).apply()
    }

    // Notifications — direction toggles. NotificationPlugin reads the same prefs
    // keys directly (shared "anchor_prefs"), so changes take effect immediately.
    val notifSendEnabled = MutableStateFlow(prefs.getBoolean("notif_send_enabled", true))
    fun setNotifSendEnabled(enabled: Boolean) {
        notifSendEnabled.value = enabled
        prefs.edit().putBoolean("notif_send_enabled", enabled).apply()
    }

    val notifReceiveEnabled = MutableStateFlow(prefs.getBoolean("notif_receive_enabled", true))
    fun setNotifReceiveEnabled(enabled: Boolean) {
        notifReceiveEnabled.value = enabled
        prefs.edit().putBoolean("notif_receive_enabled", enabled).apply()
    }

    // Package names whose notifications are never forwarded to the desktop.
    val ignoredNotifApps =
        MutableStateFlow(prefs.getStringSet("notif_ignored_apps", emptySet())?.toSet() ?: emptySet())
    fun setAppIgnored(pkg: String, ignored: Boolean) {
        val next = ignoredNotifApps.value.toMutableSet()
        if (ignored) next.add(pkg) else next.remove(pkg)
        ignoredNotifApps.value = next
        // Store a fresh copy — SharedPreferences must not be handed a set it keeps a reference to.
        prefs.edit().putStringSet("notif_ignored_apps", HashSet(next)).apply()
    }

    // Connection state is owned by AnchorApplication (process-scoped).
    // ViewModel just exposes it so UI can observe.
    val connectionState = app.connectionState
    val latencyMs = app.latencyMs
    val desktopBattery = app.desktopBattery

    // Paired devices list
    private val _pairedDevices = MutableStateFlow<List<PairedDeviceDisplay>>(emptyList())
    val pairedDevices = _pairedDevices.asStateFlow()

    // mDNS discovery of nearby desktops
    private val mdnsDiscovery = MdnsDiscovery(application)

    // Probes tethered subnets mDNS cannot see.
    private val wiredDiscovery = WiredDiscovery(viewModelScope) {
        val battery = application.registerReceiver(null, IntentFilter(Intent.ACTION_BATTERY_CHANGED))
        (battery?.getIntExtra(BatteryManager.EXTRA_PLUGGED, 0) ?: 0) != 0
    }

    /** True while the phone has a USB-tethered interface up. */
    val usbTetherActive = wiredDiscovery.usbTetherActive

    // Saved (trusted) devices including their last-known IP, kept in sync with
    // the on-disk store via refreshSavedDevices().
    private val _savedDevices = MutableStateFlow<List<TrustedDeviceEntry>>(emptyList())

    /**
     * Merged discovery list shown on the disconnected screen: every saved
     * device (online if currently on mDNS) plus any unpaired devices seen on
     * the network. Saved devices use their fresh mDNS IP when available, else
     * their stored last IP.
     */
    val deviceList: kotlinx.coroutines.flow.StateFlow<List<DeviceListEntry>> =
        combine(_savedDevices, mdnsDiscovery.devices, wiredDiscovery.devices) { saved, mdns, wired ->
            com.anchor.data.DeviceListMerger.merge(saved, mdns + wired)
        }.stateIn(viewModelScope, SharingStarted.WhileSubscribed(5000), emptyList())

    /** Every discovered address path (Wi-Fi and USB) for a desktop. */
    private fun allDiscovered(): List<com.anchor.data.DiscoveredDevice> =
        mdnsDiscovery.devices.value + wiredDiscovery.devices.value

    private fun isUsbAddress(ip: String) = wiredDiscovery.devices.value.any { it.ip == ip }

    private val _autoConnect = MutableStateFlow(
        prefs.getString("auto_connect", null)?.let { saved -> AutoConnect.entries.find { it.name == saved } }
            // Before there were three choices.
            ?: if (prefs.getBoolean("auto_reconnect", true)) AutoConnect.ON else AutoConnect.OFF
    )
    val autoConnect = _autoConnect.asStateFlow()

    fun setAutoConnect(mode: AutoConnect) {
        _autoConnect.value = mode
        prefs.edit().putString("auto_connect", mode.name).apply()
        onLink(LinkEvent.SetMode(mode))
    }

    /** Decides when to connect and when to move between USB and Wi-Fi. */
    private var link = LinkState.opened(_autoConnect.value, prefs.getBoolean("stopped_by_user", false))

    private val _connectedOverUsb = MutableStateFlow(false)
    val connectedOverUsb = _connectedOverUsb.asStateFlow()

    /** An attempt is running that the user can replace with their own. */
    private val _canTakeOver = MutableStateFlow(false)
    val canTakeOver = _canTakeOver.asStateFlow()

    private var lastDesktop: String? = prefs.getString("last_connected_device_id", null)
    private var reconnectJob: Job? = null
    /** A connection was just lost, so there is nothing to wait for before the first attempt. */
    private var dropped = false

    private fun lastWifiIps() = trustedStore.devices.mapNotNull { (id, device) ->
        device.lastIp?.takeIf { it.isNotEmpty() }?.let { id to it }
    }.toMap()

    private fun onLink(event: LinkEvent) {
        val (next, action) = link.on(event)
        if (next.stopped != link.stopped) prefs.edit().putBoolean("stopped_by_user", next.stopped).apply()
        link = next
        _connectedOverUsb.value = next.overUsb
        _canTakeOver.value = next.interruptible
        if (!next.mayAutoConnect) reconnectJob?.cancel()
        when (action) {
            is LinkAction.Switch -> networkPlugin.switchTo(action.path.host, action.deviceId)
            is LinkAction.Retry -> viewModelScope.launch {
                delay(500)
                if (link.mayRetry(action.path)) dialByItself(action.path, action.deviceId)
            }
            LinkAction.Cancel -> networkPlugin.cancelAttempt()
            null -> {}
        }
    }

    private fun dialByItself(path: LinkPath, deviceId: String) {
        if (connectionState.value.status != ConnectionStatus.DISCONNECTED || link.dial != null) return
        onLink(LinkEvent.Dialing(Dial(path, deviceId, DialedBy.AUTO)))
        networkPlugin.connect(path.host, deviceId)
    }

    /** Tries the last desktop for about two minutes, if that's allowed. */
    private fun reconnectIfWanted() {
        if (!link.mayAutoConnect || reconnectJob?.isActive == true ||
            connectionState.value.status != ConnectionStatus.DISCONNECTED
        ) return
        val atOnce = dropped
        dropped = false
        reconnectJob = viewModelScope.launch {
            if (!atOnce) delay(1000)
            // USB answers sooner than Wi-Fi does.
            for (i in 1..6) {
                if (!ReconnectPolicy.shouldWaitForWifi(link.usable(allDiscovered()))) break
                delay(500)
            }
            for (wait in RECONNECT_WAITS) {
                if (!link.mayAutoConnect) return@launch
                val target = ReconnectPolicy.pickTarget(
                    discovered = link.usable(allDiscovered()),
                    savedDeviceIds = trustedStore.devices.keys,
                    lastConnectedDeviceId = lastDesktop,
                    lastConnectedIp = lastDesktop?.let { trustedStore.devices[it]?.lastIp },
                )
                if (target == null) {
                    onLink(LinkEvent.NothingToTry)
                } else {
                    Log.i("anchor", "Auto-connect to $target")
                    dialByItself(LinkPath(target, isUsbAddress(target)), lastDesktop!!)
                }
                canTakeOver.first { trying -> !trying }
                withTimeoutOrNull(wait) { lastDesktopAppears() }
            }
            Log.i("anchor", "Auto-connect gave up")
            onLink(LinkEvent.GiveUp)
        }
    }

    /** Until the connection ends, a desktop is found or USB sharing starts. */
    private suspend fun awaitLinkChange() {
        combine(
            connectionState, mdnsDiscovery.devices, wiredDiscovery.devices, wiredDiscovery.usbTetherActive,
        ) { state, wifi, usb, tethered ->
            state.status == ConnectionStatus.CONNECTED && wifi.isEmpty() && usb.isEmpty() && !tethered
        }.first { quiet -> !quiet }
    }

    private suspend fun lastDesktopAppears() {
        val addresses = combine(mdnsDiscovery.devices, wiredDiscovery.devices) { wifi, usb ->
            (wifi + usb).filter { it.deviceId == lastDesktop }.map { it.ip }.toSet()
        }
        val known = addresses.first()
        addresses.first { it.isNotEmpty() && it != known }
    }

    /** A live session is only moved when nothing would be interrupted. */
    private fun isIdle() = !videoPlugin.isReceiving.value &&
        videoPlugin.streamStatus.value !in setOf("starting", "switching", "streaming", "paused") &&
        !cameraPlugin.isStreaming.value &&
        !audioPlugin.isMicStreaming.value && !audioPlugin.micStarting.value &&
        !audioPlugin.isDesktopAudioPlaying.value && !audioPlugin.playbackStarting.value &&
        !fileTransferPlugin.isBusy

    private fun usbGone() {
        wiredDiscovery.forgetDevices()
        onLink(LinkEvent.UsbGone(lastWifiIps()))
    }

    private val usbReceiver = object : BroadcastReceiver() {
        override fun onReceive(context: Context, intent: Intent) {
            // Unplugging cuts power at once. Android reports tethering seconds later.
            if (intent.action == Intent.ACTION_POWER_DISCONNECTED) return usbGone()
            if (intent.action == Intent.ACTION_POWER_CONNECTED) {
                wiredDiscovery.probeSoon()
                return onLink(LinkEvent.UsbBack)
            }
            // The interfaces currently shared, such as rndis0.
            val shared = intent.getStringArrayListExtra("tetherArray") ?: return
            if (shared.any(com.anchor.data.WiredProbe::isTetheredInterfaceName)) {
                onLink(LinkEvent.UsbBack)
                wiredDiscovery.probeSoon()
            } else {
                usbGone()
            }
        }
    }

    init {
        app.ensurePluginsStarted()
        StreamQuality.entries.find { it.name == prefs.getString("stream_quality", null) }
            ?.let { videoPlugin.setQuality(it) }
        videoPlugin.start(viewModelScope)  // video tied to UI lifecycle
        refreshPairedDevices()

        viewModelScope.launch {
            broker.events.collect { event ->
                when (event.target) {
                    is AnchorTarget.Gui, is AnchorTarget.Broadcast -> handleGuiEvent(event)
                    else -> {}
                }
            }
        }

        // Suppress desktop notifications while streaming (user is viewing desktop)
        viewModelScope.launch {
            videoPlugin.isReceiving.collect { receiving ->
                notificationPlugin.suppressNotifications.set(receiving)
            }
        }

    }

    private fun handleGuiEvent(event: AnchorEvent) {
        when (val msg = event.message) {
            is AnchorMessage.Json -> parseJsonMessage(msg.payload)
            else -> {}
        }
    }

    fun pairNearbyDesktop(device: DeviceListEntry) {
        onLink(LinkEvent.TakeOver)
        networkPlugin.pairNearby(device)
    }

    val pairingPrompt = networkPlugin.pairingApproval.prompt

    fun confirmPairing() = networkPlugin.pairingApproval.confirm()

    fun unpairDevice(deviceId: String) {
        trustedStore.removeDevice(deviceId)
        refreshPairedDevices()
    }

    private fun refreshPairedDevices() {
        _savedDevices.value = trustedStore.devices.values.toList()
        _pairedDevices.value = trustedStore.devices.values.map { entry ->
            PairedDeviceDisplay(
                deviceId = entry.deviceId,
                deviceName = entry.deviceName,
                fingerprint = if (entry.certificatePem.isNotEmpty()) {
                    try {
                        val base64 = entry.certificatePem
                            .replace("-----BEGIN CERTIFICATE-----", "")
                            .replace("-----END CERTIFICATE-----", "")
                            .replace("\n", "").trim()
                        val der = android.util.Base64.decode(base64, android.util.Base64.DEFAULT)
                        TrustedStore.fingerprint(der)
                    } catch (_: Exception) { "N/A" }
                } else "N/A",
                pairedAt = entry.pairedAt,
                lastSeen = entry.lastSeen,
                isOnline = networkPlugin.isConnected
            )
        }
    }

    private fun parseJsonMessage(payload: String) {
        // Connection state + latency are now handled at the Application level.
        // ViewModel only needs to handle ViewModel-specific events here.
        try {
            val json = Json.parseToJsonElement(payload).jsonObject
            val type = json["type"]?.jsonPrimitive?.content

            if (type == "connection_closed") onLink(LinkEvent.Closed)
            if (type == "connection_status") {
                val status = json["status"]?.jsonPrimitive?.content
                val host = json["host"]?.jsonPrimitive?.content ?: ""
                val deviceId = json["device_id"]?.jsonPrimitive?.content
                val dialed = json["dialed"]?.jsonPrimitive?.content != "false"
                when (status) {
                    "connected" -> {
                        reconnectJob?.cancel()
                        reconnectJob = null
                        val usb = json["usb"]?.jsonPrimitive?.content == "true"
                        onLink(LinkEvent.Connected(deviceId, LinkPath(host, usb).takeIf { dialed }))
                        lastDesktop = deviceId
                        prefs.edit().putString("last_connected_device_id", deviceId).apply()
                        // A USB address only works while the cable is in, so
                        // keep the one to go back to when it's unplugged.
                        if (dialed && !usb && host.isNotEmpty() && deviceId != null) {
                            trustedStore.updateLastIp(deviceId, host)
                        }
                        refreshPairedDevices()
                    }
                    else -> {
                        when {
                            status != "disconnected" -> onLink(LinkEvent.Connecting)
                            // Already handled when it was asked for.
                            json["reason"]?.jsonPrimitive?.content in setOf("user_disconnect", "cancelled") -> {}
                            else -> {
                                if (link.deviceId != null) dropped = true
                                onLink(LinkEvent.Disconnected)
                                if (dropped) reconnectIfWanted()
                            }
                        }
                        refreshPairedDevices()
                    }
                }
            }
        } catch (_: Exception) {}
    }

    init {
        wiredDiscovery.start()
        viewModelScope.launch {
            // The app may have been reopened while connected or connecting.
            val now = connectionState.value
            if (now.status == ConnectionStatus.CONNECTED) {
                onLink(LinkEvent.Connected(now.deviceId, now.path))
            } else if (now.status == ConnectionStatus.CONNECTING) {
                val path = LinkPath(now.host, isUsbAddress(now.host))
                onLink(LinkEvent.Dialing(Dial(path, lastDesktop, DialedBy.AUTO)))
            }
            while (true) {
                delay(1000)
                val tick = LinkEvent.Tick(
                    allDiscovered(), lastWifiIps(), isIdle(), wiredDiscovery.usbTetherActive.value, lastDesktop,
                )
                onLink(tick)
                reconnectIfWanted()
                if (link.settledAfter(tick)) awaitLinkChange()
            }
        }
        // System processes other than "system" send this, so it must be exported.
        androidx.core.content.ContextCompat.registerReceiver(
            app, usbReceiver,
            IntentFilter(TETHER_STATE_CHANGED).apply {
                addAction(Intent.ACTION_POWER_DISCONNECTED)
                addAction(Intent.ACTION_POWER_CONNECTED)
            },
            androidx.core.content.ContextCompat.RECEIVER_EXPORTED,
        )
    }

    // Start mDNS discovery while disconnected; stop it once connected.
    init {
        viewModelScope.launch {
            connectionState.collect { state ->
                if (state.status == ConnectionStatus.CONNECTED) {
                    mdnsDiscovery.stop()
                } else {
                    mdnsDiscovery.start()
                }
                // This and the event above can come in either order.
                if (dropped) reconnectIfWanted()
            }
        }
    }

    private fun isValidIpOrHost(input: String): Boolean {
        val s = input.trim()
        if (s.isEmpty()) return false
        if (s.contains(":") || s.contains("/") || s.contains(" ")) return false
        // Allow IPv4
        val ipv4Regex = Regex("^((25[0-5]|2[0-4][0-9]|[01]?[0-9][0-9]?)\\.){3}(25[0-5]|2[0-4][0-9]|[01]?[0-9][0-9]?)$")
        if (ipv4Regex.matches(s)) return true
        if (s.equals("localhost", ignoreCase = true)) return true
        // Reject all-digit single-label like "000" or "123" which are not valid IPv4 and will crash native getaddrinfo path
        if (s.matches(Regex("^[0-9]+$"))) return false
        // Allow mDNS/hostnames like "my-desktop.local" or "my-desktop" with at least 2 chars and valid chars
        // Reject single-char garbage like "g" which will never resolve and currently crashes the QUIC layer
        if (s.length < 2) return false
        val hostRegex = Regex("^[A-Za-z0-9]([A-Za-z0-9\\-\\.]*[A-Za-z0-9])?$")
        if (!hostRegex.matches(s)) return false
        return true
    }

    /**
     * Send a lightweight `ANCHOR_PROBE_V1` UDP datagram to `host:5028` so a
     * manually-entered IP can be identified as either an alternate IP for an
     * already-trusted desktop or a brand-new desktop that needs pairing.
     */
    private suspend fun probeDesktopId(host: String): String? =
        kotlinx.coroutines.withContext(kotlinx.coroutines.Dispatchers.IO) {
            runCatching {
                java.net.DatagramSocket().use { sock ->
                    sock.soTimeout = 800
                    val addr = java.net.InetAddress.getByName(host)
                    val req = "ANCHOR_PROBE_V1".toByteArray(Charsets.UTF_8)
                    sock.send(java.net.DatagramPacket(req, req.size, addr, 5028))
                    val buf = ByteArray(4096)
                    val resp = java.net.DatagramPacket(buf, buf.size)
                    sock.receive(resp)
                    val text = String(resp.data, 0, resp.length, Charsets.UTF_8)
                    val jsonStart = text.indexOf('{')
                    if (jsonStart < 0) return@use null
                    val obj = org.json.JSONObject(text.substring(jsonStart))
                    obj.optString("device_id").ifBlank { obj.optString("node_id") }.ifBlank { null }
                }
            }.getOrNull()
        }

    /** Connects to an address the user chose. */
    fun connectToPc(ip: String) {
        try {
            val clean = ip.trim()
            Log.i("anchor", "Connect button requested: host=$clean")
            if (clean.isBlank()) {
                broker.send(AnchorEvent(AnchorTarget.Gui, AnchorMessage.Json(
                    """{"type":"connection_status","status":"disconnected","error":"Enter an IP address"}"""
                )))
                return
            }
            if (!isValidIpOrHost(clean)) {
                broker.send(AnchorEvent(AnchorTarget.Gui, AnchorMessage.Json(
                    """{"type":"connection_status","status":"disconnected","error":"Enter a valid IP like 192.168.1.10"}"""
                )))
                return
            }
            val currentStatus = connectionState.value.status
            if (link.dial?.by == DialedBy.HAND || currentStatus == ConnectionStatus.CONNECTED ||
                (currentStatus != ConnectionStatus.DISCONNECTED && !link.interruptible)
            ) {
                return
            }
            onLink(LinkEvent.TakeOver)
            val discovered = allDiscovered()
            val savedIps = trustedStore.devices.mapValues { (_, device) -> device.lastIp }
            val exactId = discovered.firstOrNull {
                it.ip == clean && it.deviceId != null && it.deviceId in savedIps
            }?.deviceId ?: savedIps.entries.firstOrNull { (_, lastIp) -> lastIp == clean }?.key
            onLink(LinkEvent.Dialing(Dial(LinkPath(clean, isUsbAddress(clean)), exactId, DialedBy.HAND)))

            if (exactId != null) {
                networkPlugin.connect(clean, exactId)
                return
            }

            // Unknown IP entered manually: probe UDP 5028 first to distinguish
            // an alternate IP for a paired desktop from a brand-new desktop.
            viewModelScope.launch {
                val probedId = probeDesktopId(clean)
                if (probedId != null) {
                    if (probedId in savedIps) {
                        Log.i("anchor", "Probed $clean as trusted desktop=$probedId")
                        networkPlugin.connect(clean, probedId)
                    } else {
                        Log.i("anchor", "Probed $clean as new desktop=$probedId; starting direct pairing")
                        networkPlugin.pairDirect(clean)
                    }
                    return@launch
                }
                val fallbackId = ReconnectPolicy.manualAddressDeviceId(
                    address = clean,
                    discovered = allDiscovered(),
                    savedDeviceLastIps = trustedStore.devices.mapValues { (_, d) -> d.lastIp },
                    lastConnectedDeviceId = lastDesktop,
                )
                if (fallbackId == null) {
                    Log.i("anchor", "Starting direct pairing for new host=$clean")
                    networkPlugin.pairDirect(clean)
                } else {
                    networkPlugin.connect(clean, fallbackId)
                }
            }
        } catch (e: Exception) {
            Log.e("anchor", "connectToPc failed: ${e.message}", e)
            broker.send(AnchorEvent(AnchorTarget.Gui, AnchorMessage.Json(
                """{"type":"connection_status","status":"disconnected","error":"${e.message ?: "Connection failed"}"}"""
            )))
        }
    }

    /** Disconnects, or cancels an attempt. Holds until the next connection. */
    fun disconnect() {
        onLink(LinkEvent.Stop)
        networkPlugin.disconnect()
        videoPlugin.onTransportStopped()
        refreshPairedDevices()
    }

    override fun onCleared() {
        super.onCleared()
        // Only stop video — it's tied to the UI and pointless offscreen.
        // Network, clipboard, SMS, notifications keep running via processScope
        // while the foreground service keeps the process alive.
        videoPlugin.stop()
        mdnsDiscovery.stop()
        wiredDiscovery.stop()
        app.unregisterReceiver(usbReceiver)
    }

    fun sendTestFoghornNotification() {
        val context = getApplication<Application>().applicationContext
        val channelId = "anchor_test"

        val channel = android.app.NotificationChannel(
            channelId, "Anchor Test", android.app.NotificationManager.IMPORTANCE_DEFAULT
        )
        context.getSystemService(android.app.NotificationManager::class.java)
            .createNotificationChannel(channel)

        val notification = androidx.core.app.NotificationCompat.Builder(context, channelId)
            .setSmallIcon(R.drawable.ic_anchor)
            .setColor(com.anchor.ui.theme.ActiveAnchorPalette.accent.toArgb())
            .setContentTitle("Foghorn Test")
            .setContentText("If you see this on desktop, foghorn works!")
            .setPriority(androidx.core.app.NotificationCompat.PRIORITY_DEFAULT)
            .build()

        val nm = context.getSystemService(android.app.NotificationManager::class.java)
        nm.notify(8888, notification)
        Log.i("anchor", "Foghorn: posted test Android notification")
    }
}
