package com.anchor.core

import java.util.concurrent.ConcurrentHashMap
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.joinAll
import kotlinx.coroutines.launch

/**
 * Runs what arrives for each capability one at a time and in order. A slow capability never
 * holds up another one, and a task that fails doesn't stop the ones after it.
 */
class CapabilityQueues(private val scope: CoroutineScope, private val log: (String) -> Unit) {
    private class Queue {
        val tasks = Channel<suspend () -> Unit>(Channel.UNLIMITED)
        @Volatile var worker: Job? = null
    }

    private val queues = ConcurrentHashMap<Long, Queue>()

    private fun queue(capabilitySessionId: Long) = queues.computeIfAbsent(capabilitySessionId) { Queue() }

    /** Never waits. Tasks are kept until [start]. */
    fun add(capabilitySessionId: Long, task: suspend () -> Unit) {
        queue(capabilitySessionId).tasks.trySend(task)
    }

    /** Call once the capability's feature is ready. */
    fun start(capabilitySessionId: Long) {
        val queue = queue(capabilitySessionId)
        queue.worker = scope.launch {
            for (task in queue.tasks) {
                try {
                    task()
                } catch (error: CancellationException) {
                    throw error
                } catch (error: Exception) {
                    log("A capability could not handle an event: $error")
                }
            }
        }
    }

    /** Takes no more tasks and waits for the ones already here, except where [start] wasn't called. */
    suspend fun finish() {
        queues.values.forEach { it.tasks.close() }
        queues.values.mapNotNull { it.worker }.joinAll()
    }
}
