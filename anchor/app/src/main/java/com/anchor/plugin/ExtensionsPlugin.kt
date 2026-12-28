package com.anchor.plugin

import android.util.Log
import com.anchor.core.Plugin
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.SharedFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asSharedFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.launch
import org.anchor.sdk.AnchorCapability
import org.anchor.sdk.AnchorSessionEvent
import org.anchor.sdk.UiProtocol
import org.anchor.sdk.v2.capabilities.ui.ExtensionControlAction
import org.anchor.sdk.v2.capabilities.ui.ExtensionDescriptor
import org.anchor.sdk.v2.capabilities.ui.UiHaptic
import org.anchor.sdk.v2.capabilities.ui.UiToast

private const val TAG = "anchor.extensions"

/**
 * Extensions plugin (`org.anchor.ui@1`): receives the desktop's enabled local
 * extensions (with their custom PNG or semantic icon and declarative `UiTree`)
 * and forwards user interactions back over mTLS QUIC.
 */
class ExtensionsPlugin(private val context: android.content.Context) : Plugin {
    override val pluginId = "extensions"

    private val prefs by lazy {
        context.getSharedPreferences("anchor_extensions", android.content.Context.MODE_PRIVATE)
    }

    private val sendDispatcher = Dispatchers.IO.limitedParallelism(1)
    private var scope: CoroutineScope? = null
    @Volatile private var sdkCapability: AnchorCapability? = null

    private val _extensions = MutableStateFlow<List<ExtensionDescriptor>>(emptyList())
    val extensions: StateFlow<List<ExtensionDescriptor>> = _extensions.asStateFlow()

    private val _pinnedIds = MutableStateFlow<Set<String>>(emptySet())
    val pinnedIds: StateFlow<Set<String>> = _pinnedIds.asStateFlow()

    private val _lastToast = MutableStateFlow<UiToast?>(null)
    val lastToast: StateFlow<UiToast?> = _lastToast.asStateFlow()

    private val _haptics = MutableSharedFlow<Pair<String, UiHaptic>>(extraBufferCapacity = 1)
    /** An extension's ID and how it wants the phone to vibrate. */
    val haptics: SharedFlow<Pair<String, UiHaptic>> = _haptics.asSharedFlow()

    override fun start(scope: CoroutineScope) {
        this.scope = scope
        _pinnedIds.value = prefs.getStringSet("pinned_ids", emptySet())?.toSet() ?: emptySet()
    }

    fun togglePinned(extensionId: String) {
        val next = _pinnedIds.value.toMutableSet()
        if (!next.add(extensionId)) {
            next.remove(extensionId)
        }
        _pinnedIds.value = next
        prefs.edit().putStringSet("pinned_ids", next).apply()
    }

    override fun stop() {
        sdkCapability = null
        _extensions.value = emptyList()
    }

    fun attachSdkSession(capability: AnchorCapability) {
        sdkCapability = capability
        Log.i(TAG, "SDK extensions UI capability attached (session=${capability.sessionId})")
        refresh()
    }

    fun onTransportStopped() {
        sdkCapability = null
        _extensions.value = emptyList()
    }

    fun clearToast() {
        _lastToast.value = null
    }

    suspend fun handleSdkRecord(event: AnchorSessionEvent) {
        val capability = sdkCapability ?: return
        if (event !is AnchorSessionEvent.CapabilityRecord ||
            event.capabilitySessionId != capability.sessionId
        ) return

        when (event.typeUrl) {
            UiProtocol.CATALOG_TYPE_URL -> {
                val catalog = runCatching { UiProtocol.decodeCatalog(event.payload) }.getOrElse {
                    Log.w(TAG, "Malformed ExtensionCatalog: ${it.message}")
                    return
                }
                _extensions.value = catalog.extensionsList
                Log.i(TAG, "Received ${catalog.extensionsCount} desktop extensions")
            }
            UiProtocol.TREE_UPDATE_TYPE_URL -> {
                val update = runCatching { UiProtocol.decodeTreeUpdate(event.payload) }.getOrElse {
                    Log.w(TAG, "Malformed UiTreeUpdate: ${it.message}")
                    return
                }
                if (update.hasToast() && update.toast.message.isNotEmpty()) {
                    _lastToast.value = update.toast
                }
                if (update.haptic != UiHaptic.UI_HAPTIC_NONE) {
                    _haptics.tryEmit(update.extensionId to update.haptic)
                }
                _extensions.value = _extensions.value.map { ext ->
                    if (ext.id != update.extensionId) {
                        ext
                    } else {
                        ext.toBuilder()
                            .setStatus(update.status)
                            .setError(update.error)
                            .apply {
                                if (update.hasUiTree()) {
                                    setUiTree(update.uiTree)
                                }
                            }
                            .build()
                    }
                }
            }
        }
    }

    fun refresh() {
        sendControl("", ExtensionControlAction.EXTENSION_CONTROL_REFRESH)
    }

    fun restartExtension(extensionId: String) {
        sendControl(extensionId, ExtensionControlAction.EXTENSION_CONTROL_RESTART)
    }

    fun sendClick(extensionId: String, actionId: String) {
        sendEventPayload(UiProtocol.encodeClick(extensionId, actionId))
    }

    fun sendToggle(extensionId: String, actionId: String, checked: Boolean) {
        sendEventPayload(UiProtocol.encodeToggle(extensionId, actionId, checked))
    }

    fun sendSlider(extensionId: String, actionId: String, value: Float) {
        sendEventPayload(UiProtocol.encodeSlider(extensionId, actionId, value))
    }

    fun sendSelect(extensionId: String, actionId: String, value: String) {
        sendEventPayload(UiProtocol.encodeSelect(extensionId, actionId, value))
    }

    fun sendText(extensionId: String, actionId: String, value: String) {
        sendEventPayload(UiProtocol.encodeText(extensionId, actionId, value))
    }

    private fun sendEventPayload(bytes: ByteArray) {
        val cap = sdkCapability ?: return
        val s = scope ?: return
        s.launch(sendDispatcher) {
            runCatching { cap.sendRecord(UiProtocol.EVENT_TYPE_URL, bytes) }
                .onFailure { Log.w(TAG, "Failed sending UiEvent: ${it.message}") }
        }
    }

    private fun sendControl(extensionId: String, action: ExtensionControlAction) {
        val cap = sdkCapability ?: return
        val s = scope ?: return
        s.launch(sendDispatcher) {
            runCatching {
                cap.sendRecord(
                    UiProtocol.CONTROL_TYPE_URL,
                    UiProtocol.encodeControl(extensionId, action),
                )
            }.onFailure { Log.w(TAG, "Failed sending ExtensionControl: ${it.message}") }
        }
    }
}
