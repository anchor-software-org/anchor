package com.anchor.core

import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import kotlinx.coroutines.withTimeoutOrNull
import org.anchor.sdk.AcceptedAnchorStream
import org.anchor.sdk.AnchorCapability
import org.anchor.sdk.AnchorSession
import org.anchor.sdk.AnchorSessionEvent

/** How long features may take to handle what arrived just before the session ended. */
private const val LAST_EVENTS_MS = 500L

private const val DESKTOP_ENDPOINT = "io.anchor.desktop"

/**
 * One connection to a desktop, from opening its capabilities to its end. It has no Android
 * dependencies, so SessionEngineTest can run it against a desktop that does anything.
 *
 * - Reading never waits for a feature, so pings are always answered.
 * - A feature gets what arrives for it in order, and only once it is attached.
 * - A slow, failing or unanswered capability affects no other.
 * - What arrived before the session ended is still handled, unless that takes too long.
 * - Nothing is attached or announced after [end].
 */
class SessionEngine(
    private val session: AnchorSession,
    scope: CoroutineScope,
    private val onEvent: suspend (AnchorSessionEvent) -> Unit,
    private val onStream: suspend (AcceptedAnchorStream) -> Unit = {},
    private val onPong: (Long) -> Unit = {},
    private val log: (String) -> Unit = {},
) {
    private val features = CoroutineScope(scope.coroutineContext + SupervisorJob(scope.coroutineContext[Job]))
    private val queues = CapabilityQueues(features, log)

    /** The capability that each datagram flow belongs to. */
    private val flows = mutableMapOf<Long, Long>()
    private val opening = MutableStateFlow(0)
    private var ended = false

    /** Reads until the session ends, and returns why, or null if the desktop closed it. */
    suspend fun read(): String? = coroutineScope {
        val streams = launch {
            while (true) {
                val accepted = runCatching { session.acceptStream() }.getOrNull() ?: break
                queues.add(accepted.capabilitySessionId) { onStream(accepted) }
            }
        }
        val reason = try {
            readEvents()
            null
        } catch (error: CancellationException) {
            throw error
        } catch (error: Exception) {
            error.message ?: "the connection failed"
        } finally {
            streams.cancel()
        }
        withTimeoutOrNull(LAST_EVENTS_MS) {
            // A feature that is just being attached has messages waiting too.
            opening.first { it == 0 }
            queues.finish()
        }
        reason
    }

    private suspend fun readEvents() {
        while (true) {
            when (val event = session.nextEvent()) {
                is AnchorSessionEvent.CapabilityRecord -> {
                    log("SDK record received: ${event.typeUrl}")
                    queues.add(event.capabilitySessionId) { onEvent(event) }
                }
                is AnchorSessionEvent.DatagramFlowOpenRequested -> {
                    flows[event.flowId] = event.capabilitySessionId
                    queues.add(event.capabilitySessionId) { onEvent(event) }
                }
                is AnchorSessionEvent.DatagramFlowClosed ->
                    flows.remove(event.flowId)?.let { queues.add(it) { onEvent(event) } }
                is AnchorSessionEvent.Ping -> session.sendPong(event.nonce)
                is AnchorSessionEvent.Pong -> onPong(event.nonce)
                is AnchorSessionEvent.SessionClosed -> return log("SDK peer closed the session (reason=${event.reasonValue})")
                else -> log("Ignoring $event")
            }
        }
    }

    /** Opens a capability if the desktop offers it. Returns null if that didn't work. */
    suspend fun open(name: String, attach: (AnchorCapability) -> Unit = {}): AnchorCapability? {
        if (!session.peer.advertises(DESKTOP_ENDPOINT, name, 1)) {
            log("Peer did not advertise $name; skipping")
            return null
        }
        opening.update { it + 1 }
        return try {
            session.openCapability(DESKTOP_ENDPOINT, name, 1).also { capability ->
                unlessEnded { attach(capability) }
                queues.start(capability.sessionId)
                log("SDK $name capability attached (session=${capability.sessionId})")
            }
        } catch (error: CancellationException) {
            throw error
        } catch (error: Exception) {
            log("Failed to open $name: ${error.message}")
            null
        } finally {
            opening.update { it - 1 }
        }
    }

    /** Runs [step] before [end] returns, or not at all. */
    fun unlessEnded(step: () -> Unit): Unit = synchronized(this) {
        if (ended) throw CancellationException("the session ended")
        step()
    }

    fun end() {
        synchronized(this) { ended = true }
        features.cancel()
    }
}
