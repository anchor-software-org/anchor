# Use your phone as a webcam

Anchor exposes your Android phone camera as a webcam on Linux. The desktop creates an `Anchor Camera` device at `/dev/video42` that apps such as OBS, Zoom, and Discord can use.

## Before you start

- Install Anchor on your Linux desktop and Android phone. See [Installation](/docs/installation).
- Pair and connect both devices.
- Install `v4l2loopback` for your Linux distribution. Anchor loads the module, but the package must be installed first.

## Set up the desktop

1. Open Anchor on Linux and go to **Settings**.
2. Find the **Phone As Camera** section.
3. Under **Setup**, click **Create camera**. Enter your password if the system asks for administrator permission.
4. Wait until the status shows **ready** and the device shows `/dev/video42`.
5. If more than one phone is connected, pick the phone under **Camera source**. Choose **Automatic** to let Anchor pick a connected camera-capable phone.

If you want Anchor to recreate the virtual camera when it starts, enable **Enable on startup**.

## Start the camera on Android

1. Open Anchor on Android and open **Camera** from the navigation menu.
2. Grant camera permission if Android asks.
3. Check that the status says **Ready to stream**.
4. Tap the camera button. The status changes to show the live FPS and **streaming**.
5. Select **Anchor Camera** in your Linux video app.

Tap the camera button again to stop streaming. Tap the flip button to switch between the front and rear cameras.

## Adjust stream settings

On Android, tap the gear icon to open **Stream settings**. You can pick 15, 24, 30, 48, or 60 FPS and set the bitrate between 500 and 8000 kbps.

On Linux, configure **Stream defaults** under **Phone As Camera**. If Android settings override the desktop, tap **Use desktop defaults** on the phone.

The desktop also provides live controls for zoom, exposure, torch, and camera switching. The torch works only on the rear camera when the phone has a flash.

## Troubleshooting

### Create camera fails

Install the `v4l2loopback` package and click **Create camera** again. On Ubuntu and Debian, the package is `v4l2loopback-dkms`. If the module still fails to load, check that it was built for your running kernel. If Secure Boot is enabled, you may need to sign the module.

### The video app cannot find Anchor Camera

Check that **Phone As Camera** shows **ready** and `/dev/video42`. Restart your video app after creating the device, because some apps cache their camera list on startup.

### The preview is black or frozen

Open **Camera** on Android and check the status. Start streaming only when it shows **Ready to stream**. If it shows **Not connected**, reconnect the phone in Anchor and try again.

### The video is slow or low quality

Lower the FPS or bitrate in **Stream settings** on Android. A weak Wi-Fi connection can also drop frames. Switch to USB tethering if you want a more stable link.
