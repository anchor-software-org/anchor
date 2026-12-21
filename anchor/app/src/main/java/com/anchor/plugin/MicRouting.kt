package com.anchor.plugin

import android.content.Context
import android.media.AudioDeviceCallback
import android.media.AudioDeviceInfo
import android.media.AudioManager
import android.media.AudioRecord
import android.media.AudioRouting
import android.os.Build
import android.os.Handler
import android.os.Looper
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.asStateFlow

internal data class MicInput(val id: Int, val label: String)

private fun AudioDeviceInfo.inputLabel(): String? = when (type) {
    AudioDeviceInfo.TYPE_BUILTIN_MIC -> when (address) {
        "bottom" -> "Phone · Bottom mic"
        "back" -> "Phone · Rear mic"
        "top" -> "Phone · Top mic"
        else -> "Phone microphone"
    }
    AudioDeviceInfo.TYPE_BLUETOOTH_SCO, AudioDeviceInfo.TYPE_BLE_HEADSET -> "Bluetooth · $productName"
    AudioDeviceInfo.TYPE_WIRED_HEADSET -> "Wired headset · $productName"
    AudioDeviceInfo.TYPE_USB_DEVICE, AudioDeviceInfo.TYPE_USB_HEADSET,
    AudioDeviceInfo.TYPE_USB_ACCESSORY -> "USB · $productName"
    AudioDeviceInfo.TYPE_LINE_ANALOG, AudioDeviceInfo.TYPE_LINE_DIGITAL -> "Line in · $productName"
    else -> null
}

/** Device IDs are valid only while connected. Never retain a stale ID across reconnects. */
internal class MicRouting(context: Context) : AudioDeviceCallback() {
    private val manager = context.getSystemService(AudioManager::class.java)
    private val handler = Handler(Looper.getMainLooper())
    private val _inputs = MutableStateFlow<List<MicInput>>(emptyList())
    val inputs = _inputs.asStateFlow()
    private val _selected = MutableStateFlow<Int?>(null)
    val selected = _selected.asStateFlow()
    private val _active = MutableStateFlow<String?>(null)
    val active = _active.asStateFlow()
    private val _warning = MutableStateFlow<String?>(null)
    val warning = _warning.asStateFlow()
    private var devices = emptyList<AudioDeviceInfo>()
    private var recorder: AudioRecord? = null
    private var communicationId: Int? = null
    private val listener = AudioRouting.OnRoutingChangedListener { updateActive() }

    fun start() {
        manager.registerAudioDeviceCallback(this, handler)
        refresh()
    }

    fun stop() = manager.unregisterAudioDeviceCallback(this)

    override fun onAudioDevicesAdded(added: Array<out AudioDeviceInfo>) = refresh()
    override fun onAudioDevicesRemoved(removed: Array<out AudioDeviceInfo>) = refresh()

    @Synchronized
    private fun refresh() {
        devices = manager.getDevices(AudioManager.GET_DEVICES_INPUTS).filter { it.inputLabel() != null }
        _inputs.value = devices.map { device ->
            val name = device.inputLabel()!!
            val duplicate = devices.count { it.inputLabel() == name } > 1
            MicInput(device.id, if (duplicate) "$name (${device.id})" else name)
        }
        if (_selected.value != null && devices.none { it.id == _selected.value }) {
            select(null)
            _warning.value = "Input disconnected. Using the system default."
        }
    }

    @Synchronized
    fun select(id: Int?) {
        if (id != null && devices.none { it.id == id }) return
        _selected.value = id
        _warning.value = null
        recorder?.let { applyRoute(it) }
    }

    @Synchronized
    fun attach(record: AudioRecord) {
        recorder = record
        record.addOnRoutingChangedListener(listener, handler)
        applyRoute(record)
    }

    @Synchronized
    fun updateActive() {
        val device = recorder?.routedDevice
        _active.value = device?.let { d ->
            _inputs.value.find { it.id == d.id }?.label ?: d.inputLabel() ?: d.productName.toString()
        }
    }

    @Synchronized
    fun detach(record: AudioRecord) {
        if (recorder !== record) return
        recorder = null
        record.removeOnRoutingChangedListener(listener)
        _active.value = null
        clearCommunicationRoute()
    }

    private fun clearCommunicationRoute() {
        if (Build.VERSION.SDK_INT >= 31 && communicationId != null) {
            manager.clearCommunicationDevice()
            communicationId = null
        }
    }

    private fun applyRoute(record: AudioRecord) {
        val device = devices.find { it.id == _selected.value }
        _warning.value = null
        clearCommunicationRoute()
        // Bluetooth voice profiles must be activated via the matching output endpoint.
        if (Build.VERSION.SDK_INT >= 31 && device != null &&
            (device.type == AudioDeviceInfo.TYPE_BLUETOOTH_SCO || device.type == AudioDeviceInfo.TYPE_BLE_HEADSET)
        ) {
            val outputs = manager.availableCommunicationDevices.filter { it.type == device.type }
            val output = outputs.find { it.address == device.address } ?: outputs.singleOrNull()
            if (output != null && manager.setCommunicationDevice(output)) {
                communicationId = output.id
            } else {
                _warning.value = "Bluetooth voice mode unavailable. Check the active input."
            }
        }
        if (!record.setPreferredDevice(device)) {
            _warning.value = "Android rejected this input. Check the active microphone."
        }
        updateActive()
    }
}
