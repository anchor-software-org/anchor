package com.anchor.plugin

import android.Manifest
import android.annotation.SuppressLint
import android.bluetooth.BluetoothDevice
import android.bluetooth.BluetoothManager
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.PackageManager
import android.media.AudioDeviceInfo
import android.media.AudioManager
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.provider.ContactsContract
import android.telecom.TelecomManager
import android.telephony.TelephonyCallback
import android.telephony.TelephonyManager
import android.util.Log
import androidx.core.content.ContextCompat
import com.anchor.core.Plugin
import java.util.UUID
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.launch
import org.anchor.sdk.AnchorCapability
import org.anchor.sdk.AnchorSession
import org.anchor.sdk.AnchorSessionEvent
import org.anchor.sdk.CallsProtocol
import org.anchor.sdk.v2.capabilities.calls.CallCommandAction
import org.anchor.sdk.v2.capabilities.calls.CallStatePhase

data class PhoneCallUiState(
    val callId: String = "",
    val callerName: String = "",
    val callerNumber: String = "",
    val phase: CallStatePhase = CallStatePhase.CALL_STATE_PHASE_IDLE,
    val muted: Boolean = false,
    val audioOnPc: Boolean = false,
    val startedAtUnixMs: Long = 0L,
)

/**
 * Android Calls & Call-Audio bridge for `org.anchor.calls@1`.
 *
 * Monitors Android call state (when `READ_PHONE_STATE` is granted), resolves
 * caller names via Contacts, pushes live `CallState` updates to Desktop, and
 * executes Desktop `CallCommand` requests (`ANSWER`, `DECLINE`, `HANGUP`,
 * `SET_MUTE`, `SET_AUDIO_ROUTE`).
 */
class CallsPlugin(
    private val context: Context,
) : Plugin {

    override val pluginId = "calls"

    companion object {
        private const val TAG = "CallsPlugin"

        internal fun mapTelephonyState(state: Int): CallStatePhase = when (state) {
            TelephonyManager.CALL_STATE_RINGING -> CallStatePhase.CALL_STATE_PHASE_RINGING
            TelephonyManager.CALL_STATE_OFFHOOK -> CallStatePhase.CALL_STATE_PHASE_ACTIVE
            TelephonyManager.CALL_STATE_IDLE -> CallStatePhase.CALL_STATE_PHASE_ENDED
            else -> CallStatePhase.CALL_STATE_PHASE_IDLE
        }

        internal fun sanitizeDialNumber(raw: String): String? {
            val trimmed = raw.trim()
            if (trimmed.isEmpty()) return null
            val validChars = trimmed.all { ch ->
                ch in '0'..'9' || ch in "+*#-().,; "
            }
            if (!validChars || trimmed.none { it in '0'..'9' }) return null
            return trimmed
        }
    }

    private var scope: CoroutineScope? = null

    @Volatile
    private var sdkCapability: AnchorCapability? = null

    private var telephonyCallback: Any? = null
    private var bondReceiver: BroadcastReceiver? = null

    private val _callState = MutableStateFlow(PhoneCallUiState())
    val callState: StateFlow<PhoneCallUiState> = _callState.asStateFlow()

    private val _bluetoothBonded = MutableStateFlow(false)
    val bluetoothBonded: StateFlow<Boolean> = _bluetoothBonded.asStateFlow()

    override fun start(scope: CoroutineScope) {
        this.scope = scope
        registerTelephonyListenerIfPermitted()
    }

    override fun stop() {
        unregisterTelephonyListener()
        unregisterBondReceiver()
        sdkCapability = null
    }

    fun attachSdkSession(session: AnchorSession, capability: AnchorCapability) {
        sdkCapability = capability
        registerTelephonyListenerIfPermitted()
        // If a call is currently active/ringing when the session attaches, sync it immediately.
        val cur = _callState.value
        if (cur.phase == CallStatePhase.CALL_STATE_PHASE_RINGING ||
            cur.phase == CallStatePhase.CALL_STATE_PHASE_ACTIVE
        ) {
            publishState(cur)
        }
    }

    fun clearRemoteState() {
        sdkCapability = null
    }

    fun handleSdkRecord(event: AnchorSessionEvent.CapabilityRecord) {
        when (event.typeUrl) {
            CallsProtocol.COMMAND_TYPE_URL -> {
                val cmd = runCatching { CallsProtocol.decodeCommand(event.payload) }.getOrNull() ?: return
                Log.i(TAG, "Received CallCommand action=${cmd.action} callId=${cmd.callId} muted=${cmd.muted} audioOnPc=${cmd.audioOnPc}")
                when (cmd.action) {
                    CallCommandAction.CALL_COMMAND_ACTION_ANSWER -> answerCall(routeToPc = cmd.audioOnPc)
                    CallCommandAction.CALL_COMMAND_ACTION_DECLINE,
                    CallCommandAction.CALL_COMMAND_ACTION_HANGUP -> endCall()
                    CallCommandAction.CALL_COMMAND_ACTION_SET_MUTE -> setMicMuted(cmd.muted)
                    CallCommandAction.CALL_COMMAND_ACTION_SET_AUDIO_ROUTE -> setBluetoothAudioRoute(cmd.audioOnPc)
                    CallCommandAction.CALL_COMMAND_ACTION_DIAL -> dialCall(cmd.phoneNumber, routeToPc = cmd.audioOnPc)
                    else -> Unit
                }
            }
            CallsProtocol.BT_PAIR_OFFER_TYPE_URL -> {
                val offer = runCatching { CallsProtocol.decodePairOffer(event.payload) }.getOrNull() ?: return
                Log.i(TAG, "Received BluetoothPairOffer mac=${offer.adapterMac} name=${offer.adapterName}")
                startBluetoothBonding(offer.adapterMac)
            }
        }
    }

    private fun hasBluetoothConnectPermission(): Boolean =
        Build.VERSION.SDK_INT < Build.VERSION_CODES.S ||
            ContextCompat.checkSelfPermission(context, Manifest.permission.BLUETOOTH_CONNECT) ==
                PackageManager.PERMISSION_GRANTED

    private fun unregisterBondReceiver() {
        bondReceiver?.let { r -> runCatching { context.unregisterReceiver(r) } }
        bondReceiver = null
    }

    private fun sendPairStatus(
        paired: Boolean,
        connected: Boolean = false,
        deviceName: String = "",
        error: String = "",
    ) {
        val cap = sdkCapability ?: return
        val bytes = CallsProtocol.encodePairStatus(
            paired = paired,
            connected = connected,
            deviceName = deviceName,
            error = error,
        )
        scope?.launch(Dispatchers.IO) {
            runCatching { cap.sendRecord(CallsProtocol.BT_PAIR_STATUS_TYPE_URL, bytes) }
                .onFailure { Log.w(TAG, "Failed to send BluetoothPairStatus: ${it.message}") }
        }
    }

    @SuppressLint("MissingPermission")
    private fun startBluetoothBonding(desktopMac: String) {
        if (!hasBluetoothConnectPermission()) {
            sendPairStatus(paired = false, error = "Grant Bluetooth permission on phone")
            return
        }
        val btMgr = context.getSystemService(Context.BLUETOOTH_SERVICE) as? BluetoothManager
        val adapter = btMgr?.adapter
        if (adapter == null) {
            sendPairStatus(paired = false, error = "Bluetooth unavailable on phone")
            return
        }
        if (!adapter.isEnabled) {
            sendPairStatus(paired = false, error = "Turn on Bluetooth on phone first")
            return
        }
        val normalized = desktopMac.trim().uppercase()
        val remote = runCatching { adapter.getRemoteDevice(normalized) }.getOrElse {
            sendPairStatus(paired = false, error = "Invalid Bluetooth MAC: $normalized")
            return
        }
        val localName = runCatching { adapter.name.orEmpty() }.getOrDefault("")
        if (remote.bondState == BluetoothDevice.BOND_BONDED) {
            Log.i(TAG, "Already bonded with $normalized")
            _bluetoothBonded.value = true
            sendPairStatus(paired = true, connected = false, deviceName = localName)
            return
        }

        unregisterBondReceiver()
        val receiver = object : BroadcastReceiver() {
            override fun onReceive(ctx: Context?, intent: Intent?) {
                if (intent?.action != BluetoothDevice.ACTION_BOND_STATE_CHANGED) return
                @Suppress("DEPRECATION")
                val dev = intent.getParcelableExtra<BluetoothDevice>(BluetoothDevice.EXTRA_DEVICE) ?: return
                if (!dev.address.equals(normalized, ignoreCase = true)) return
                val bondState = intent.getIntExtra(BluetoothDevice.EXTRA_BOND_STATE, BluetoothDevice.BOND_NONE)
                val prevState = intent.getIntExtra(BluetoothDevice.EXTRA_PREVIOUS_BOND_STATE, BluetoothDevice.BOND_NONE)
                Log.i(TAG, "Bond state changed for $normalized: $prevState -> $bondState")
                when (bondState) {
                    BluetoothDevice.BOND_BONDED -> {
                        _bluetoothBonded.value = true
                        unregisterBondReceiver()
                        sendPairStatus(paired = true, connected = true, deviceName = localName)
                    }
                    BluetoothDevice.BOND_NONE -> {
                        if (prevState == BluetoothDevice.BOND_BONDING) {
                            unregisterBondReceiver()
                            sendPairStatus(paired = false, error = "Bluetooth pairing cancelled or failed on phone")
                        }
                    }
                }
            }
        }
        bondReceiver = receiver
        val filter = IntentFilter(BluetoothDevice.ACTION_BOND_STATE_CHANGED)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            context.registerReceiver(receiver, filter, Context.RECEIVER_EXPORTED)
        } else {
            @Suppress("UnspecifiedRegisterReceiverFlag")
            context.registerReceiver(receiver, filter)
        }

        val started = runCatching { remote.createBond() }.getOrDefault(false)
        Log.i(TAG, "createBond($normalized) started=$started")
        if (!started) {
            unregisterBondReceiver()
            sendPairStatus(paired = false, error = "Android rejected createBond() for $normalized")
        }
    }

    fun hasPhoneStatePermission(): Boolean =
        ContextCompat.checkSelfPermission(context, Manifest.permission.READ_PHONE_STATE) ==
            PackageManager.PERMISSION_GRANTED

    fun hasAnswerCallPermission(): Boolean =
        ContextCompat.checkSelfPermission(context, Manifest.permission.ANSWER_PHONE_CALLS) ==
            PackageManager.PERMISSION_GRANTED

    fun hasCallPhonePermission(): Boolean =
        ContextCompat.checkSelfPermission(context, Manifest.permission.CALL_PHONE) ==
            PackageManager.PERMISSION_GRANTED

    private fun registerTelephonyListenerIfPermitted() {
        if (telephonyCallback != null) return
        if (!hasPhoneStatePermission()) {
            Log.d(TAG, "READ_PHONE_STATE not granted yet; call monitoring idle")
            return
        }
        val tm = context.getSystemService(Context.TELEPHONY_SERVICE) as? TelephonyManager ?: return
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            val cb = object : TelephonyCallback(), TelephonyCallback.CallStateListener {
                override fun onCallStateChanged(state: Int) {
                    onTelephonyStateChanged(state, incomingNumber = null)
                }
            }
            runCatching {
                tm.registerTelephonyCallback(context.mainExecutor, cb)
                telephonyCallback = cb
                Log.i(TAG, "Registered TelephonyCallback.CallStateListener")
            }.onFailure { Log.w(TAG, "Failed to register TelephonyCallback: ${it.message}") }
        }
    }

    private fun unregisterTelephonyListener() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            val cb = telephonyCallback as? TelephonyCallback ?: return
            val tm = context.getSystemService(Context.TELEPHONY_SERVICE) as? TelephonyManager
            runCatching { tm?.unregisterTelephonyCallback(cb) }
        }
        telephonyCallback = null
    }

    internal fun onTelephonyStateChanged(state: Int, incomingNumber: String?) {
        val phase = mapTelephonyState(state)
        val prev = _callState.value
        val next = when (phase) {
            CallStatePhase.CALL_STATE_PHASE_RINGING -> {
                val number = incomingNumber?.trim().orEmpty()
                val contact = if (number.isNotEmpty()) lookupContactName(number) else ""
                PhoneCallUiState(
                    callId = if (prev.callId.isNotEmpty() && prev.phase == CallStatePhase.CALL_STATE_PHASE_RINGING) {
                        prev.callId
                    } else {
                        "call-${UUID.randomUUID().toString().take(8)}"
                    },
                    callerName = contact.ifEmpty { number.ifEmpty { "Incoming call" } },
                    callerNumber = number,
                    phase = phase,
                    muted = false,
                    audioOnPc = isBluetoothScoActive(),
                    startedAtUnixMs = System.currentTimeMillis(),
                )
            }
            CallStatePhase.CALL_STATE_PHASE_ACTIVE -> {
                prev.copy(
                    callId = prev.callId.ifEmpty { "call-${UUID.randomUUID().toString().take(8)}" },
                    callerName = prev.callerName.ifEmpty { "Active call" },
                    phase = phase,
                    audioOnPc = isBluetoothScoActive(),
                    startedAtUnixMs = if (prev.startedAtUnixMs > 0L) prev.startedAtUnixMs else System.currentTimeMillis(),
                )
            }
            else -> {
                prev.copy(phase = CallStatePhase.CALL_STATE_PHASE_ENDED)
            }
        }
        _callState.value = next
        publishState(next)
        if (next.phase == CallStatePhase.CALL_STATE_PHASE_ENDED) {
            _callState.value = PhoneCallUiState()
        }
    }

    private fun publishState(state: PhoneCallUiState) {
        val cap = sdkCapability ?: return
        val bytes = CallsProtocol.encodeState(
            callId = state.callId,
            callerName = state.callerName,
            callerNumber = state.callerNumber,
            phase = state.phase,
            muted = state.muted,
            audioOnPc = state.audioOnPc,
            startedAtUnixMs = state.startedAtUnixMs,
            canAnswer = state.phase == CallStatePhase.CALL_STATE_PHASE_RINGING && hasAnswerCallPermission(),
            canHangup = (state.phase == CallStatePhase.CALL_STATE_PHASE_RINGING ||
                state.phase == CallStatePhase.CALL_STATE_PHASE_ACTIVE) && hasAnswerCallPermission(),
        )
        scope?.launch(Dispatchers.IO) {
            runCatching { cap.sendRecord(CallsProtocol.STATE_TYPE_URL, bytes) }
                .onFailure { Log.w(TAG, "Failed to send CallState: ${it.message}") }
        }
    }

    @SuppressLint("MissingPermission")
    private fun dialCall(rawNumber: String, routeToPc: Boolean) {
        val number = sanitizeDialNumber(rawNumber)
        if (number == null) {
            Log.w(TAG, "Ignoring invalid dial number")
            return
        }
        val uri = Uri.fromParts("tel", number, null)
        val contactName = lookupContactName(number).ifEmpty { number }
        _callState.value = _callState.value.copy(
            callerName = contactName,
            callerNumber = number,
        )

        if (hasCallPhonePermission()) {
            val telecom = context.getSystemService(Context.TELECOM_SERVICE) as? TelecomManager
            val placed = runCatching {
                if (telecom != null) {
                    telecom.placeCall(uri, Bundle())
                    true
                } else {
                    false
                }
            }.onFailure {
                Log.w(TAG, "TelecomManager.placeCall failed, trying ACTION_CALL: ${it.message}")
            }.getOrDefault(false)

            if (!placed) {
                runCatching {
                    val intent = Intent(Intent.ACTION_CALL, uri).apply {
                        addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                    }
                    context.startActivity(intent)
                }.onFailure {
                    Log.w(TAG, "ACTION_CALL failed: ${it.message}")
                }
            }
        } else {
            Log.i(TAG, "CALL_PHONE permission not granted; falling back to ACTION_DIAL")
            runCatching {
                val intent = Intent(Intent.ACTION_DIAL, uri).apply {
                    addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                }
                context.startActivity(intent)
            }.onFailure {
                Log.w(TAG, "ACTION_DIAL fallback failed: ${it.message}")
            }
        }

        if (routeToPc) setBluetoothAudioRoute(true)
    }

    @SuppressLint("MissingPermission")
    private fun answerCall(routeToPc: Boolean) {
        var answered = false
        if (hasAnswerCallPermission()) {
            val telecom = context.getSystemService(Context.TELECOM_SERVICE) as? TelecomManager
            answered = runCatching {
                @Suppress("DEPRECATION")
                telecom?.acceptRingingCall()
                telecom != null
            }.getOrDefault(false)
        }
        if (!answered) {
            AnchorNotificationListener.invokeCallNotificationAction(answer = true)
        }
        if (routeToPc) setBluetoothAudioRoute(true)
    }

    @SuppressLint("MissingPermission")
    private fun endCall() {
        var ended = false
        if (hasAnswerCallPermission() && Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
            val telecom = context.getSystemService(Context.TELECOM_SERVICE) as? TelecomManager
            ended = runCatching {
                @Suppress("DEPRECATION")
                telecom?.endCall() == true
            }.getOrDefault(false)
        }
        if (!ended) {
            val fallback = AnchorNotificationListener.invokeCallNotificationAction(answer = false)
            Log.i(TAG, "TelecomManager.endCall() returned false; notification fallback=$fallback")
        }
    }

    private fun setMicMuted(muted: Boolean) {
        val am = context.getSystemService(Context.AUDIO_SERVICE) as? AudioManager ?: return
        runCatching {
            am.isMicrophoneMute = muted
            val next = _callState.value.copy(muted = muted)
            _callState.value = next
            publishState(next)
        }.onFailure { Log.w(TAG, "setMicMuted failed: ${it.message}") }
    }

    private fun setBluetoothAudioRoute(routeToPc: Boolean) {
        val am = context.getSystemService(Context.AUDIO_SERVICE) as? AudioManager ?: return
        runCatching {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
                if (routeToPc) {
                    val btSco = am.availableCommunicationDevices.firstOrNull {
                        it.type == AudioDeviceInfo.TYPE_BLUETOOTH_SCO ||
                            it.type == AudioDeviceInfo.TYPE_BLE_HEADSET
                    }
                    if (btSco != null) {
                        am.setCommunicationDevice(btSco)
                    }
                } else {
                    am.clearCommunicationDevice()
                }
            }
            val next = _callState.value.copy(audioOnPc = routeToPc)
            _callState.value = next
            publishState(next)
        }.onFailure { Log.w(TAG, "setBluetoothAudioRoute failed: ${it.message}") }
    }

    private fun isBluetoothScoActive(): Boolean {
        val am = context.getSystemService(Context.AUDIO_SERVICE) as? AudioManager ?: return false
        return if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            val dev = am.communicationDevice
            dev?.type == AudioDeviceInfo.TYPE_BLUETOOTH_SCO || dev?.type == AudioDeviceInfo.TYPE_BLE_HEADSET
        } else {
            false
        }
    }

    private fun lookupContactName(number: String): String {
        if (ContextCompat.checkSelfPermission(context, Manifest.permission.READ_CONTACTS) !=
            PackageManager.PERMISSION_GRANTED
        ) {
            return ""
        }
        return runCatching {
            val uri = Uri.withAppendedPath(ContactsContract.PhoneLookup.CONTENT_FILTER_URI, Uri.encode(number))
            context.contentResolver.query(
                uri,
                arrayOf(ContactsContract.PhoneLookup.DISPLAY_NAME),
                null,
                null,
                null,
            )?.use { cursor ->
                if (cursor.moveToFirst()) cursor.getString(0).orEmpty() else ""
            }.orEmpty()
        }.getOrDefault("")
    }
}
