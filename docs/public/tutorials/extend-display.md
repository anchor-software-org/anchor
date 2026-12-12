# Use your phone as a second display

Anchor streams a Linux Wayland display to your Android phone or tablet. With a virtual display, you can move desktop windows onto your phone and interact with them by touch.

![Virtual display builder matching Pixel 9 Pro and Galaxy Tab S10 dimensions](../assets/gallery/desktop-display.png)

## Requirements

- A Linux desktop running Wayland.
- A compositor that provides `zwlr_screencopy_manager_v1`.
- A paired and connected Android phone or tablet. See [Installation](/docs/installation).
- Sway, if you want Anchor to create virtual displays. Hyprland can stream existing outputs, but Anchor does not create or resize a Hyprland virtual output.

Other wlroots compositors can mirror existing outputs, but virtual displays are not available there. See [Compatibility](/docs/compatibility).

## Create and stream a virtual display

1. Open Anchor on your Linux desktop and select **Display** (Sideboat).
2. Under **Extended display**, click **Create virtual display**.
3. Choose **Match phone** or **Custom size**.
   - **Match phone** uses the connected device's resolution.
   - **Custom size** requires even dimensions of at least `64 x 64`.
4. If you chose **Match phone**, select the orientation and scale (`0.25x`, `0.5x`, `Native`, or `2x`).
5. Click **Create display**.

Anchor creates a headless Sway output and places it to the right of your existing monitors. You can now drag windows onto it.

6. Select the new output in the **Output** list. It is labeled **Created by Anchor**.
7. Click **Start streaming**.
8. Open Anchor on your phone. The desktop stream appears when the first frames arrive. Double-tap the video to enter fullscreen.

## Control the display from your phone

1. Open **Settings** on the Android app and enable **Touch input on stream**.
2. Open the stream in fullscreen.
3. Tap to click, or drag to move the pointer or a window.
4. If you prefer relative pointer movement, enable the touchpad option in Settings.
5. Tap the close button in the top-left corner to exit fullscreen.

Keyboard input works when your Wayland compositor exposes the virtual-keyboard protocol.

## Mirror an existing display

To mirror a physical monitor instead of creating a virtual one, select the monitor in the **Output** list and click **Start streaming**.

## Reduce desktop CPU use

**Low CPU streaming** is on by default. Anchor sends each frame's packets to QUIC as a batch
instead of waiting between packets. If motion becomes less smooth on your Wi-Fi, turn it off
under **Settings → Display & Encoding** and restart the stream to use paced sending.

## Stop and remove the display

1. Click **Stop streaming** on the desktop (or tap **Stop stream** on the phone).
2. Under **Extended display**, click **Destroy** next to the Anchor virtual display.

Destroying the virtual display removes the headless Sway output. It does not change your physical monitor layout.

## Troubleshooting

### No outputs are listed

Your compositor may not expose `zwlr_screencopy_manager_v1`, or Anchor may not be running in a Wayland session. Check [Compatibility](/docs/compatibility).

### The virtual display cannot be created

Anchor-managed virtual displays require Sway. Check that `swaymsg` is available and that custom dimensions are even numbers of at least `64 x 64`.

### The phone shows "Waiting for stream"

Check that both devices are connected, an output is selected, and **Start streaming** is active on the desktop.

### Touch input does not respond

Enable **Touch input on stream** on the phone and switch to fullscreen. Pointer and keyboard input also depend on your compositor's Wayland protocols.

### The stream feels slow

Try a smaller virtual display or a lower scale. VAAPI hardware encoding lowers CPU usage when available. Anchor falls back to software encoding otherwise.
