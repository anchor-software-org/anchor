package com.anchor.plugin

/**
 * Tracks the chosen monitor by name. Positions shift whenever a monitor is
 * plugged in or removed, so they are only used to talk to the list on screen.
 */
internal class DisplayPicker {
    private var names: List<String> = emptyList()
    /** What the user tapped. Kept while the monitor is unplugged. */
    private var picked: String? = null
    /** What the desktop says it is streaming. */
    private var streaming: String? = null

    @get:Synchronized
    val selectedIndex: Int
        get() = names.indexOf(streaming).takeIf { it >= 0 }
            ?: names.indexOf(picked).coerceAtLeast(0)

    /** Name of the highlighted monitor, or empty to let the desktop choose. */
    @get:Synchronized
    val selectedName: String
        get() = names.getOrNull(selectedIndex).orEmpty()

    @Synchronized
    fun onList(newNames: List<String>) {
        names = newNames
    }

    /** Returns the picked monitor's name, or null if the position is not in the list. */
    @Synchronized
    fun pick(index: Int): String? {
        val name = names.getOrNull(index) ?: return null
        picked = name
        streaming = null
        return name
    }

    @Synchronized
    fun onStatus(state: String, index: Int?) {
        if (state == "idle" || state == "error") {
            streaming = null
        } else if (index != null) {
            streaming = names.getOrNull(index)
        }
    }
}
