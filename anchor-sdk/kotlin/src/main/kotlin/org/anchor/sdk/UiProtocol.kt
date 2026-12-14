package org.anchor.sdk

import org.anchor.sdk.v2.CapabilityAdvertisement
import org.anchor.sdk.v2.EndpointAdvertisement
import org.anchor.sdk.v2.capabilities.ui.ExtensionCatalog
import org.anchor.sdk.v2.capabilities.ui.ExtensionControl
import org.anchor.sdk.v2.capabilities.ui.ExtensionControlAction
import org.anchor.sdk.v2.capabilities.ui.UiEvent
import org.anchor.sdk.v2.capabilities.ui.UiTreeUpdate

/** Typed records for `org.anchor.ui@1` (declarative extension UI). */
object UiProtocol {
    const val ENDPOINT_ID = "io.anchor.desktop"
    const val CAPABILITY_NAME = "org.anchor.ui"
    const val CAPABILITY_MAJOR = 1

    const val CATALOG_TYPE_URL =
        "type.googleapis.com/anchor.v2.capabilities.ui.ExtensionCatalog"
    const val TREE_UPDATE_TYPE_URL =
        "type.googleapis.com/anchor.v2.capabilities.ui.UiTreeUpdate"
    const val EVENT_TYPE_URL =
        "type.googleapis.com/anchor.v2.capabilities.ui.UiEvent"
    const val CONTROL_TYPE_URL =
        "type.googleapis.com/anchor.v2.capabilities.ui.ExtensionControl"

    fun advertisement(): CapabilityAdvertisement = CapabilityAdvertisement.newBuilder()
        .setName(CAPABILITY_NAME)
        .setMajor(CAPABILITY_MAJOR)
        .addRecordTypeUrls(CATALOG_TYPE_URL)
        .addRecordTypeUrls(TREE_UPDATE_TYPE_URL)
        .addRecordTypeUrls(EVENT_TYPE_URL)
        .addRecordTypeUrls(CONTROL_TYPE_URL)
        .build()

    fun endpointAdvertisement(): EndpointAdvertisement = EndpointAdvertisement.newBuilder()
        .setEndpointId(ENDPOINT_ID)
        .addCapabilities(advertisement())
        .build()

    fun decodeCatalog(bytes: ByteArray): ExtensionCatalog = ExtensionCatalog.parseFrom(bytes)

    fun decodeTreeUpdate(bytes: ByteArray): UiTreeUpdate = UiTreeUpdate.parseFrom(bytes)

    fun encodeClick(extensionId: String, actionId: String): ByteArray = UiEvent.newBuilder()
        .setExtensionId(extensionId)
        .setActionId(actionId)
        .setClick(true)
        .build()
        .toByteArray()

    fun encodeToggle(extensionId: String, actionId: String, checked: Boolean): ByteArray =
        UiEvent.newBuilder()
            .setExtensionId(extensionId)
            .setActionId(actionId)
            .setToggleValue(checked)
            .build()
            .toByteArray()

    fun encodeSlider(extensionId: String, actionId: String, value: Float): ByteArray =
        UiEvent.newBuilder()
            .setExtensionId(extensionId)
            .setActionId(actionId)
            .setSliderValue(value)
            .build()
            .toByteArray()

    fun encodeSelect(extensionId: String, actionId: String, value: String): ByteArray =
        UiEvent.newBuilder()
            .setExtensionId(extensionId)
            .setActionId(actionId)
            .setSelectValue(value)
            .build()
            .toByteArray()

    fun encodeText(extensionId: String, actionId: String, value: String): ByteArray =
        UiEvent.newBuilder()
            .setExtensionId(extensionId)
            .setActionId(actionId)
            .setTextValue(value)
            .build()
            .toByteArray()

    fun encodeControl(extensionId: String, action: ExtensionControlAction): ByteArray =
        ExtensionControl.newBuilder()
            .setExtensionId(extensionId)
            .setAction(action)
            .build()
            .toByteArray()
}
