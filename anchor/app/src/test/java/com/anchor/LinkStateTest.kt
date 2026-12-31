package com.anchor

import com.anchor.data.AutoConnect
import com.anchor.data.Dial
import com.anchor.data.DialedBy
import com.anchor.data.DiscoveredDevice
import com.anchor.data.LinkAction
import com.anchor.data.LinkEvent
import com.anchor.data.LinkPath
import com.anchor.data.LinkState
import com.anchor.data.ReconnectPolicy
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

private const val PC = "pc"
private const val OTHER = "other"
private val WIFI = LinkPath("192.168.1.10", usb = false)
private val USB = LinkPath("10.20.0.2", usb = true)

/**
 * A phone and a PC joined by Wi-Fi and a cable, either of which can fail at any
 * moment, and a user who can step in at any moment. The code that decides is the
 * real one. Statuses and cable signals wait in a queue, so they can arrive after
 * things have changed again. Another paired PC is always on the network.
 */
private data class Sim(
    val mode: AutoConnect = AutoConnect.ON,
    val link: LinkState = LinkState.opened(mode, stopped = false),
    /** Whether the user steps in. Otherwise more can go wrong with the links. */
    val user: Boolean = false,
    // The world
    val cable: Boolean = false,
    val usbWorks: Boolean = true,
    val wifiUp: Boolean = true,
    val preferUsb: Boolean = true,
    val busy: Boolean = false,
    val cablePc: String = PC,
    // The phone around the deciding code
    val listed: Boolean = false,
    val wifiKnown: Boolean = true,
    val dialing: Dial? = null,
    val live: LinkPath? = null,
    val offline: Boolean = true,
    val statuses: List<LinkEvent> = emptyList(),
    val signals: List<Boolean> = emptyList(),
    val retry: LinkPath? = null,
    // What the user did, tracked apart from the code being tested
    val toldGone: Boolean = false,
    val pressedDisconnect: Boolean = false,
    val byHand: Boolean = false,
    val hadLink: Boolean = false,
    val gaveUp: Boolean = false,
    val absent: Boolean = true,
) {
    private val wifi get() = if (wifiKnown) mapOf(PC to WIFI.host) else emptyMap()
    private val found: List<DiscoveredDevice>
        get() = listOfNotNull(
            DiscoveredDevice(OTHER, "other", "192.168.1.20", 5027),
            DiscoveredDevice(cablePc, "pc", USB.host, 5027, wired = true, preferUsb = preferUsb).takeIf { listed },
            // The phone stops looking on Wi-Fi while it's connected.
            DiscoveredDevice(PC, "pc", WIFI.host, 5027).takeIf { wifiUp && offline },
        )

    fun up(path: LinkPath) = if (path.usb) cable && usbWorks && cablePc == PC else wifiUp

    private fun send(event: LinkEvent): Sim {
        val (next, action) = link.on(event)
        val sim = copy(link = next)
        return when (action) {
            null -> sim
            is LinkAction.Retry -> sim.copy(retry = action.path)
            is LinkAction.Switch -> {
                assertEquals("moves to the same PC", PC, action.deviceId)
                assertTrue("interrupts only for a lost cable", !busy || event is LinkEvent.UsbGone || live == null)
                sim.close().dial(next.dial!!)
            }
            LinkAction.Cancel -> sim.close()
        }
    }

    private fun close() = copy(live = null, dialing = null, statuses = statuses + LinkEvent.Closed)

    /** What NetworkPlugin.connect does: nothing if a connection exists. */
    private fun dial(dial: Dial): Sim {
        if (dialing != null || live != null) return this
        val path = dial.path
        if (dial.by != DialedBy.HAND) {
            assertTrue("dials USB after the cable is pulled", !path.usb || !toldGone)
            assertFalse("connects after Disconnect", pressedDisconnect)
            assertFalse("gets in the way of the user", byHand && dial.by == DialedBy.AUTO)
        }
        assertTrue("dials another PC's cable", !path.usb || cablePc == PC)
        return copy(dialing = dial, statuses = statuses + LinkEvent.Connecting)
    }

    private fun connectTo(dial: Dial) = if (offline && link.dial == null) send(LinkEvent.Dialing(dial)).dial(dial) else this

    fun finishDial(works: Boolean): Sim {
        val path = dialing?.path ?: return this
        return if (works) copy(dialing = null).connected(path, path)
        else copy(dialing = null, statuses = statuses + LinkEvent.Disconnected)
    }

    private fun connected(over: LinkPath, dialed: LinkPath?) =
        copy(live = over, statuses = statuses + LinkEvent.Connected(PC, dialed))

    fun dropDead() = if (live == null || up(live)) this
    else copy(live = null, statuses = statuses + LinkEvent.Disconnected)

    fun pcDials(): Sim {
        if (live != null || dialing != null || !wifiUp) return this
        return copy(statuses = statuses + LinkEvent.Connecting).connected(WIFI, null)
    }

    fun deliverStatus(): Sim {
        val status = statuses.firstOrNull() ?: return this
        val old = LinkEvent.Closed in statuses
        val connected = status is LinkEvent.Connected && !old
        val lost = status == LinkEvent.Disconnected && !old
        return copy(
            statuses = statuses.drop(1),
            offline = status == LinkEvent.Disconnected ||
                (status == LinkEvent.Closed && statuses.getOrNull(1) != LinkEvent.Connecting),
            wifiKnown = wifiKnown || status == LinkEvent.Connected(PC, WIFI),
            pressedDisconnect = pressedDisconnect && !connected,
            byHand = byHand && !connected,
            gaveUp = gaveUp && !connected,
            hadLink = (hadLink || connected) && !(lost && mode == AutoConnect.OFF),
        ).send(status)
    }

    fun deliverSignal(): Sim = when (signals.firstOrNull()) {
        null -> this
        true -> copy(signals = signals.drop(1), toldGone = false).send(LinkEvent.UsbBack)
        false -> copy(signals = signals.drop(1), listed = false, toldGone = true).send(LinkEvent.UsbGone(wifi)).also {
            assertTrue("stays on a pulled cable", !wifiKnown || (!it.link.overUsb && it.link.dial?.path?.usb != true))
        }
    }

    fun fireRetry(): Sim {
        val path = retry ?: return this
        val sim = copy(retry = null)
        return if (link.mayRetry(path)) sim.connectTo(Dial(path, PC, DialedBy.AUTO)) else sim
    }

    fun autoConnect(): Sim {
        if (!offline || !link.mayAutoConnect) return this
        assertTrue("connects while off", mode != AutoConnect.OFF)
        assertTrue("connects without a dropped connection", mode == AutoConnect.ON || hadLink)
        assertFalse("carries on after giving up", gaveUp)
        val target = ReconnectPolicy.pickTarget(
            link.usable(found), setOf(PC, OTHER), PC, WIFI.host.takeIf { wifiKnown },
        ) ?: return send(LinkEvent.NothingToTry)
        assertTrue("picks another PC", target == USB.host || target == WIFI.host)
        return connectTo(Dial(if (target == USB.host) USB else WIFI, PC, DialedBy.AUTO))
    }

    fun tick(): Sim {
        val visible = found.any { it.deviceId == PC }
        val appeared = visible && absent
        return copy(absent = !visible, gaveUp = gaveUp && !appeared)
            .send(LinkEvent.Tick(found, wifi, idle = !busy, tethered = cable, lastDesktop = PC))
    }

    // The user

    private fun type() = copy(byHand = true, hadLink = false).send(LinkEvent.TakeOver)

    private fun connectByHand(): Sim {
        if (link.deviceId != null || link.dial?.by == DialedBy.HAND || !(offline || link.interruptible)) return this
        val replaces = live == null && (dialing == null || link.interruptible)
        val dial = Dial(WIFI, PC, DialedBy.HAND)
        return type().send(LinkEvent.Dialing(dial)).dial(dial).also {
            if (replaces) assertEquals("ignores the user", dial, it.dialing)
        }
    }

    private fun disconnect() =
        send(LinkEvent.Stop).close().copy(pressedDisconnect = true, hadLink = false)

    private fun choose(mode: AutoConnect): Sim {
        if (mode == this.mode) return this
        val on = mode == AutoConnect.ON
        val next = copy(
            mode = mode,
            byHand = byHand && !on,
            gaveUp = gaveUp && !on,
        ).send(LinkEvent.SetMode(mode))
        assertTrue("carries on after being turned down", on || next.dialing?.by != DialedBy.AUTO)
        // A drop or failed move it hasn't heard about yet still counts.
        val connectedOrMoving = link.deviceId != null || link.dial?.by == DialedBy.MOVE
        return next.copy(hadLink = hadLink && (on || next.live != null || next.dialing != null || connectedOrMoving))
    }

    /** By then it has looked around many times, and any move has long ended. */
    private fun giveUp() = if (!link.mayAutoConnect || !offline || link.dial?.by == DialedBy.MOVE) this
    else tick().copy(gaveUp = true, hadLink = false).send(LinkEvent.GiveUp)

    private fun reopenApp(): Sim {
        var sim = this
        while (sim.statuses.isNotEmpty()) sim = sim.deliverStatus()
        val opened = sim.copy(
            link = LinkState.opened(mode, sim.link.stopped),
            retry = null, byHand = false, hadLink = sim.live != null, gaveUp = false, absent = true, toldGone = false,
        )
        val running = sim.dialing?.copy(by = DialedBy.AUTO)
        return when {
            sim.live != null -> opened.send(LinkEvent.Connected(PC, sim.live))
            running != null -> opened.copy(dialing = running).send(LinkEvent.Dialing(running))
            else -> opened
        }
    }

    private fun moveCable() = copy(cable = !cable, signals = signals + !cable)

    /** Everything that could happen next, in any order. */
    fun next(): List<Pair<String, Sim>> = (
        listOfNotNull(
            ("cable " + if (cable) "pulled" else "plugged in").takeIf { signals.size < 2 }?.let { it to moveCable() },
            "Wi-Fi ${if (wifiUp) "drops" else "returns"}" to copy(wifiUp = !wifiUp),
            "probe" to copy(listed = cable),
            "status arrives" to deliverStatus(),
            "cable signal arrives" to deliverSignal(),
            "dial finishes" to finishDial(dialing != null && up(dialing.path)),
            "dial fails" to finishDial(false),
            "dead link noticed" to dropDead(),
            "PC dials the phone" to pcDials(),
            "retry" to fireRetry(),
            "auto-connect" to autoConnect(),
            "tick" to tick(),
        ) + if (user) listOf(
            "user types" to if (link.deviceId == null) type() else this,
            "user connects" to connectByHand(),
            "user disconnects" to disconnect(),
            "gives up" to giveUp(),
            "app reopened" to reopenApp(),
        ) + AutoConnect.entries.map { "set to $it" to choose(it) }
        else listOf(
            "USB ${if (usbWorks) "breaks" else "works"}" to copy(usbWorks = !usbWorks),
            "preference changes" to copy(preferUsb = !preferUsb),
            "stream ${if (busy) "stops" else "starts"}" to copy(busy = !busy),
            "late probe reply" to copy(listed = true),
        )
    ).filter { (_, sim) -> sim != this && sim.statuses.size <= 3 }

    /** Lets everything pending play out while nothing else changes. */
    fun settle(): Sim {
        var sim = copy(busy = false)
        repeat(20) {
            val before = sim
            while (sim.signals.isNotEmpty()) sim = sim.deliverSignal()
            sim = sim.copy(listed = cable).dropDead()
            while (sim.statuses.isNotEmpty()) sim = sim.deliverStatus()
            sim = sim.finishDial(sim.dialing != null && sim.up(sim.dialing!!.path))
            while (sim.statuses.isNotEmpty()) sim = sim.deliverStatus()
            sim = sim.fireRetry().autoConnect().tick()
            if (sim == before) return sim
        }
        // With nothing reachable it keeps trying.
        if (up(USB) || up(WIFI)) throw AssertionError("keeps switching: $sim")
        return sim
    }

    /** What's wrong with where the phone ended up, or null. */
    fun problem(): String? {
        val canUse = listOf(USB, WIFI).filter(::up)
        val mayStayOffline = pressedDisconnect || byHand || gaveUp || when (mode) {
            AutoConnect.OFF -> true
            AutoConnect.RECONNECT -> !hadLink
            AutoConnect.ON -> false
        }
        return when {
            canUse.isEmpty() -> "connected to nothing".takeIf { live != null }
            live == null -> "never connects over $canUse".takeIf { !mayStayOffline }
            link.deviceId != PC -> "thinks it's offline"
            link.path != null && link.path != live -> "thinks it's on ${link.path}"
            canUse.size == 1 -> null
            preferUsb && live != USB && USB.host !in link.failedUsb -> "stays off USB"
            !preferUsb && live != WIFI && wifiKnown && !link.triedWifi -> "stays off Wi-Fi"
            else -> null
        }
    }
}

class LinkStateTest {
    /** Visits every state reachable from [start]. Reports the shortest way to a failure. */
    private fun explore(start: Sim): Int {
        val cameFrom = hashMapOf<Sim, Pair<Sim, String>?>(start to null)
        val queue = ArrayDeque(listOf(start))
        fun steps(sim: Sim) = generateSequence(cameFrom[sim]) { cameFrom[it.first] }.map { it.second }.toList().reversed()
        while (queue.isNotEmpty()) {
            val sim = queue.removeFirst()
            try {
                val end = sim.settle()
                end.problem()?.let { throw AssertionError("$it: $end") }
                for ((step, next) in sim.next()) {
                    if (next in cameFrom) continue
                    cameFrom[next] = sim to step
                    queue += next
                }
            } catch (e: AssertionError) {
                throw AssertionError("${e.message}\nafter: ${steps(sim)}\nfrom: $sim", e)
            }
        }
        return cameFrom.size
    }

    @Test
    fun alwaysEndsUpOnTheRightLink() {
        val visited = explore(Sim()) + explore(Sim(wifiKnown = false))
        println("LinkState: $visited states of links")
        assertTrue("explored only $visited states", visited > 10_000)
    }

    @Test
    fun connectsByItselfOnlyWhenAllowed() {
        val visited = AutoConnect.entries.sumOf { explore(Sim(mode = it, user = true)) }
        println("LinkState: $visited states of user choices")
        assertTrue("explored only $visited states", visited > 10_000)
    }

    @Test
    fun neverUsesAnotherPcsCable() {
        explore(Sim(cablePc = OTHER))
    }

    /** The phone stops checking then, so checking again must never have anything to do. */
    @Test
    fun aSettledConnectionHasNothingLeftToCheck() {
        var settled = 0
        for (seed in 1..20_000) {
            val random = kotlin.random.Random(seed)
            var link = LinkState.opened(AutoConnect.entries.random(random), stopped = random.nextBoolean())
            repeat(random.nextInt(1, 12)) {
                val path = listOf(WIFI, USB, null).random(random)
                val found = listOf(
                    DiscoveredDevice(PC, "pc", WIFI.host, 5027),
                    DiscoveredDevice(PC, "pc", USB.host, 5027, wired = true, preferUsb = random.nextBoolean()),
                ).filter { random.nextInt(3) == 0 }
                val tick = LinkEvent.Tick(
                    found, if (random.nextBoolean()) mapOf(PC to WIFI.host) else emptyMap(),
                    idle = random.nextBoolean(), tethered = random.nextInt(3) == 0, lastDesktop = PC,
                )
                link = link.on(
                    listOf(
                        LinkEvent.Connected(PC, path), LinkEvent.Connected(PC, path), LinkEvent.Disconnected,
                        LinkEvent.Closed, LinkEvent.UsbGone(tick.wifi), LinkEvent.UsbBack, LinkEvent.GiveUp,
                        LinkEvent.Dialing(Dial(path ?: WIFI, PC, DialedBy.entries.random(random))),
                        LinkEvent.SetMode(AutoConnect.entries.random(random)), LinkEvent.TakeOver, tick,
                    ).random(random),
                ).first.on(tick).first
                if (link.settledAfter(tick)) {
                    settled++
                    for (idle in listOf(true, false)) {
                        assertEquals("seed $seed", link to null, link.on(tick.copy(idle = idle, wifi = mapOf(PC to WIFI.host))))
                    }
                }
            }
        }
        assertTrue("only $settled settled", settled > 1_000)
    }
}
