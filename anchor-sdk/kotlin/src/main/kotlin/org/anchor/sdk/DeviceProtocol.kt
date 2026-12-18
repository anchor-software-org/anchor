package org.anchor.sdk

import com.google.protobuf.ByteString
import org.anchor.sdk.v2.CapabilityAdvertisement
import org.anchor.sdk.v2.EndpointAdvertisement
import org.anchor.sdk.v2.capabilities.device.DeviceState
import org.anchor.sdk.v2.capabilities.device.OpenUrl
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

    const val ENDPOINT_ID = "io.anchor.desktop"
    const val CAPABILITY_NAME = "org.anchor.device"
    const val CAPABILITY_MAJOR = 1
    const val STATE_TYPE_URL =
        "type.googleapis.com/anchor.v2.capabilities.device.DeviceState"
    const val THEME_CATALOG_TYPE_URL =
        "type.googleapis.com/anchor.v2.capabilities.device.ThemeCatalog"
    const val OPEN_URL_TYPE_URL =
        "type.googleapis.com/anchor.v2.capabilities.device.OpenUrl"
    const val MAX_HANDOFF_URL_BYTES = 4096

    fun advertisement(): CapabilityAdvertisement = CapabilityAdvertisement.newBuilder()
        .setName(CAPABILITY_NAME)
        .setMajor(CAPABILITY_MAJOR)
        .addRecordTypeUrls(STATE_TYPE_URL)
        .addRecordTypeUrls(THEME_CATALOG_TYPE_URL)
        .addRecordTypeUrls(OPEN_URL_TYPE_URL)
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

    /**
     * Strictly validate an Instant URL Handoff target.
     *
     * Only `http://` and `https://` URLs with a non-empty host, `<= 4096` UTF-8
     * bytes, no ASCII control characters/newlines, no whitespace, and no shell
     * metacharacters are accepted.
     */
    fun validateHandoffUrl(url: String): String {
        if (url.any { it.code < 0x20 || it.code == 0x7f }) {
            throw IllegalArgumentException("URL must not contain ASCII control characters or newlines")
        }
        val trimmed = url.trim()
        if (trimmed.isEmpty()) {
            throw IllegalArgumentException("URL must not be empty")
        }
        if (trimmed.toByteArray(Charsets.UTF_8).size > MAX_HANDOFF_URL_BYTES) {
            throw IllegalArgumentException("URL exceeds maximum length of $MAX_HANDOFF_URL_BYTES bytes")
        }
        if (trimmed.any { it.isWhitespace() }) {
            throw IllegalArgumentException("URL must not contain whitespace")
        }
        if (trimmed.any { isDisallowedShellMetachar(it) }) {
            throw IllegalArgumentException("URL contains disallowed shell metacharacters")
        }

        val schemeSep = trimmed.indexOf("://")
        if (schemeSep <= 0) {
            throw IllegalArgumentException("URL must use http:// or https://")
        }
        val rawScheme = trimmed.substring(0, schemeSep)
        val scheme = rawScheme.lowercase()
        if (scheme != "http" && scheme != "https") {
            throw IllegalArgumentException("unsupported URL scheme '$rawScheme'")
        }
        val rest = trimmed.substring(schemeSep + 3)

        val authorityEnd = rest.indexOfFirst { it == '/' || it == '?' || it == '#' }
            .let { if (it < 0) rest.length else it }
        val authority = rest.substring(0, authorityEnd)
        if (authority.isEmpty()) {
            throw IllegalArgumentException("URL must include a non-empty host")
        }
        if (authority.contains('@')) {
            throw IllegalArgumentException("URL authority must not contain userinfo")
        }

        validateAuthority(authority)
        return "$scheme://$rest"
    }

    fun validateHandoffUrlOrNull(url: String?): String? =
        if (url == null) null else runCatching { validateHandoffUrl(url) }.getOrNull()

    fun encodeOpenUrl(url: String): ByteArray {
        val validated = validateHandoffUrl(url)
        return OpenUrl.newBuilder()
            .setUrl(validated)
            .build()
            .toByteArray()
    }

    fun decodeOpenUrl(bytes: ByteArray): String {
        val parsed = OpenUrl.parseFrom(bytes)
        return validateHandoffUrl(parsed.url)
    }

    private fun isDisallowedShellMetachar(c: Char): Boolean = when (c) {
        '`', '$', ';', '|', '<', '>', '\\', '"', '\'', '{', '}' -> true
        else -> false
    }

    private fun validateAuthority(authority: String) {
        if (authority.startsWith('[')) {
            val closeIdx = authority.indexOf(']')
            if (closeIdx < 0) {
                throw IllegalArgumentException("unterminated IPv6 host literal")
            }
            val ipv6Host = authority.substring(1, closeIdx)
            if (ipv6Host.isEmpty() || !ipv6Host.all { it.isAsciiHexDigit() || it == ':' || it == '.' }) {
                throw IllegalArgumentException("invalid IPv6 host literal")
            }
            val afterClose = authority.substring(closeIdx + 1)
            if (afterClose.isNotEmpty()) {
                if (!afterClose.startsWith(':')) {
                    throw IllegalArgumentException("unexpected characters after IPv6 host literal")
                }
                validatePort(afterClose.substring(1))
            }
            return
        }

        val colonIdx = authority.indexOf(':')
        val host = if (colonIdx >= 0) authority.substring(0, colonIdx) else authority
        val port = if (colonIdx >= 0) authority.substring(colonIdx + 1) else null
        if (host.isEmpty()) {
            throw IllegalArgumentException("URL must include a non-empty host")
        }
        if (host.startsWith('.') || host.endsWith('.') || host.contains("..")) {
            throw IllegalArgumentException("URL host has invalid dot placement")
        }
        if (host.startsWith('-') || host.endsWith('-')) {
            throw IllegalArgumentException("URL host has invalid hyphen placement")
        }
        if (!host.all { it.isAsciiAlnum() || it == '-' || it == '.' || (it.code >= 0x80 && !it.isISOControl()) }) {
            throw IllegalArgumentException("URL host contains invalid characters")
        }
        if (port != null) {
            validatePort(port)
        }
    }

    private fun validatePort(portStr: String) {
        if (portStr.isEmpty() || !portStr.all { it in '0'..'9' }) {
            throw IllegalArgumentException("URL port must be numeric")
        }
        val port = portStr.toIntOrNull()
            ?: throw IllegalArgumentException("URL port out of range")
        if (port !in 1..65535) {
            throw IllegalArgumentException("URL port out of range")
        }
    }

    private fun Char.isAsciiAlnum(): Boolean =
        this in 'a'..'z' || this in 'A'..'Z' || this in '0'..'9'

    private fun Char.isAsciiHexDigit(): Boolean =
        this in '0'..'9' || this in 'a'..'f' || this in 'A'..'F'
}
