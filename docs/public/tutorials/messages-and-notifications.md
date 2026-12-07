# Messages and notifications

Anchor syncs your Android SMS and MMS conversations and forwards phone notifications to your Linux desktop.

## Read and send SMS and MMS

![Synced SMS conversation threads and chat view on Linux desktop](../assets/gallery/desktop-messages.png)

### Before you start

- Pair and connect your Android phone. See [Installation](/docs/installation).
- Grant SMS and Contacts permissions in the Anchor Android app so Anchor can read threads and show contact names and photos.

### Reply from Linux

1. Open Anchor on Linux and select your phone in the sidebar.
2. Open the **Messages** tab.
3. Use the search bar to filter conversations by contact name or message text.
4. Click a thread to view messages and MMS attachments.
5. Type a reply in the message box and press **Enter** to send.

Anchor sends the message through your phone and updates the conversation thread on both devices.

## View Android notifications on Linux

![Mirrored Android notifications in the device overview tab](../assets/gallery/desktop-overview.png)

### Enable notification sync

1. Open Anchor on Android.
2. Grant **Notification access** when prompted, or enable Anchor in Android's system **Notification access** settings.
3. Keep the phone connected to your Linux desktop.

New Android notifications appear through your Wayland desktop notification daemon. You can also review recent notifications in the **Overview** tab for that device.

## Troubleshooting

### Threads or contact names are missing

Check that Anchor has SMS and Contacts permissions on Android. If you just granted permission, reconnect the phone or reopen the **Messages** tab to refresh.

### Notifications do not appear on Linux

Confirm that Anchor is enabled under Android's **Notification access** settings and that a notification daemon (such as `mako`, `dunst`, or `swaync`) is running on your Linux desktop.
