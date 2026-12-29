package com.anchor.plugin

import android.util.Log
import java.util.UUID
import java.util.concurrent.atomic.AtomicLong

/**
 * Structured, bounded Sideboat receiver trace. It writes several lines per
 * frame, so it's off unless `adb shell setprop log.tag.anchor.timing DEBUG`
 * was run before connecting.
 *
 * `clock_ns` is Android's monotonic clock and must not be compared directly
 * with desktop monotonic timestamps.  The ANFR presentation timestamp is
 * retained separately as `source_pts_us` for frame correlation.
 */
internal class SideboatTrace(
    private val tag: String = "anchor.timing",
    private val enabled: Boolean = Log.isLoggable(tag, Log.DEBUG),
    private val log: (String) -> Unit = { message -> Log.i(tag, message) },
) {
    val runId: String = UUID.randomUUID().toString().replace("-", "")
    private val eventSequence = AtomicLong()

    fun event(name: String, vararg fields: Pair<String, Any?>) {
        if (!enabled) return
        val values = buildList {
            add("schema=sideboat-trace-v1")
            add("run_id=$runId")
            add("event_seq=${eventSequence.incrementAndGet()}")
            add("event=$name")
            add("clock=android_monotonic_ns")
            add("clock_ns=${System.nanoTime()}")
            fields.forEach { (key, value) ->
                if (value != null) add("$key=${value.toString().replace(WHITESPACE, "_")}")
            }
        }.joinToString(" ")
        log(values)
    }

    private companion object {
        val WHITESPACE = Regex("\\s+")
    }
}
