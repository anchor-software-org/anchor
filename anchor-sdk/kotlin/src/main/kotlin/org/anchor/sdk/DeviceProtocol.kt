package org.anchor.sdk

import com.google.protobuf.ByteString
import org.anchor.sdk.v2.CapabilityAdvertisement
import org.anchor.sdk.v2.EndpointAdvertisement
import org.anchor.sdk.v2.capabilities.device.DeviceRing
import org.anchor.sdk.v2.capabilities.device.DeviceState
import org.anchor.sdk.v2.capabilities.device.ThemeCatalog
import org.anchor.sdk.v2.capabilities.device.ThemeEntry

/** Canonical v1 device-state capability names and protobuf helpers. */
object DeviceProtocol {
    data class State(
        val batteryPercent: Int,
        val charging: Boolean,
        val onWifi: Boolean,
        val deviceName: String,
        val displayWidth: Int,
        val displayHeight: Int,
        val displayDpi: Int = 0,
    )

    data class ThemeItem(
        val id: String,
        val name: String,
        val json: String,
    )

    data class ThemeCatalogData(
        val themes: List<ThemeItem>,
        val activeThemeId: String,
    )

    data class Ring(
        val active: Boolean,
        val reason: String = "",
    )

    const val ENDPOINT_ID = "io.anchor.desktop"
    const val CAPABILITY_NAME = "org.anchor.device"
    const val CAPABILITY_MAJOR = 1
    const val STATE_TYPE_URL =
        "type.googleapis.com/anchor.v2.capabilities.device.DeviceState"
    const val THEME_CATALOG_TYPE_URL =
        "type.googleapis.com/anchor.v2.capabilities.device.ThemeCatalog"
    const val RING_TYPE_URL =
        "type.googleapis.com/anchor.v2.capabilities.device.DeviceRing"

    fun advertisement(): CapabilityAdvertisement = CapabilityAdvertisement.newBuilder()
        .setName(CAPABILITY_NAME)
        .setMajor(CAPABILITY_MAJOR)
        .addRecordTypeUrls(STATE_TYPE_URL)
        .addRecordTypeUrls(THEME_CATALOG_TYPE_URL)
        .addRecordTypeUrls(RING_TYPE_URL)
        .build()

    fun endpointAdvertisement(): EndpointAdvertisement = EndpointAdvertisement.newBuilder()
        .setEndpointId(ENDPOINT_ID)
        .addCapabilities(advertisement())
        .build()

    fun encodeState(
        batteryPercent: Int,
        charging: Boolean,
        onWifi: Boolean,
        deviceName: String,
        displayWidth: Int = 0,
        displayHeight: Int = 0,
        displayDpi: Int = 0,
    ): ByteArray {
        require(batteryPercent in 0..100) { "batteryPercent must be in 0..100" }
        require(displayWidth >= 0 && displayHeight >= 0) { "display dimensions must not be negative" }
        return DeviceState.newBuilder()
            .setBatteryPercent(batteryPercent)
            .setCharging(charging)
            .setOnWifi(onWifi)
            .setDeviceName(deviceName)
            .setDisplayWidth(displayWidth)
            .setDisplayHeight(displayHeight)
            .setDisplayDpi(displayDpi.coerceAtLeast(0))
            .build()
            .toByteArray()
    }

    fun decodeState(bytes: ByteArray): State = DeviceState.parseFrom(bytes).let {
        State(
            it.batteryPercent,
            it.charging,
            it.onWifi,
            it.deviceName,
            it.displayWidth,
            it.displayHeight,
            it.displayDpi,
        )
    }

    fun encodeThemeCatalog(
        themes: List<ThemeItem>,
        activeThemeId: String,
    ): ByteArray {
        val builder = ThemeCatalog.newBuilder()
            .setActiveThemeId(activeThemeId)
        for (item in themes) {
            builder.addThemes(
                ThemeEntry.newBuilder()
                    .setId(item.id)
                    .setName(item.name)
                    .setJson(item.json)
                    .build(),
            )
        }
        return builder.build().toByteArray()
    }

    fun decodeThemeCatalog(bytes: ByteArray): ThemeCatalogData = ThemeCatalog.parseFrom(bytes).let { catalog ->
        ThemeCatalogData(
            themes = catalog.themesList.map { entry ->
                ThemeItem(
                    id = entry.id,
                    name = entry.name,
                    json = entry.json,
                )
            },
            activeThemeId = catalog.activeThemeId,
        )
    }

    fun encodeRing(active: Boolean, reason: String = ""): ByteArray =
        DeviceRing.newBuilder()
            .setActive(active)
            .setReason(reason)
            .build()
            .toByteArray()

    fun decodeRing(bytes: ByteArray): Ring = DeviceRing.parseFrom(bytes).let {
        Ring(
            active = it.active,
            reason = it.reason,
        )
    }
}
