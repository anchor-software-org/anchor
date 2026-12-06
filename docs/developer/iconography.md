# Anchor Iconography Standard

All Anchor clients (Linux GPUI Desktop, Android, iPadOS/iOS) must use one consistent icon language so UI surfaces never diverge across platforms.

## 1. Canonical Anchor Logo (Brand Mark)

**Never draw a custom SVG/Canvas anchor silhouette.** Always use the single canonical tilted Anchor logo asset:

- **Master source:** `assets/anchor_logo_transparent.png` (800×800 RGBA)
- **Desktop GPUI (`16–20px` UI):** `anchor-desktop/assets/icons/anchor_logo_ui.png` (pre-filtered 40×40 Lanczos3 via `icons::anchor_logo(size)`)
- **Android:** `R.drawable.anchor_logo` (`anchor/app/src/main/res/drawable-xxxhdpi/anchor_logo.png`) + themed adaptive launcher foregrounds (`ic_launcher_fg_*.xml` with `android:inset="30%"` and `android:gravity="fill"`)
- **iPadOS / iOS:** `Image("AnchorLogo")` (`anchor-ios/Anchor/Assets.xcassets/AnchorLogo.imageset/`)

## 2. UI Line-Art Icon Set (Zed / Lucide Stroke Grammar)

Every UI icon across Desktop and Mobile follows the exact same vector specification:

- **Grid:** `24×24` viewBox
- **Style:** `fill="none"`, `stroke="currentColor"`, `stroke-width="1.75"`, `stroke-linecap="round"`, `stroke-linejoin="round"`
- **Desktop source of truth:** `anchor-desktop/assets/icons/ic_*.svg` registered in `anchor-desktop/src/ui/icons.rs` (verified by `ui::icons::tests::all_embedded_icons_load_as_valid_svgs`)
- **Android parity set:** `anchor/app/src/main/java/com/anchor/ui/AnchorIcons.kt` (matching `ImageVector` paths)

### Standard Feature-to-Icon Mapping

| Feature / Action | Desktop Constant (`ui/icons.rs`) | SVG File |
| :--- | :--- | :--- |
| Devices / Brand | `IC_ANCHOR` (renders `anchor_logo`) | `anchor_logo_ui.png` |
| Sideboat / Extend Display | `IC_SAILBOAT` | `ic_sailboat.svg` |
| Displays / Monitor | `IC_MONITOR` | `ic_monitor.svg` |
| Files / Folder / Open Dir | `IC_FOLDER` | `ic_folder.svg` |
| Open External / Native App | `IC_ARROW_UP_RIGHT` | `ic_arrow_up_right.svg` |
| Messages / SMS | `IC_MESSAGE` | `ic_message.svg` |
| Camera / Webcam | `IC_CAMERA` / `IC_CAMERA_FLIP` | `ic_camera.svg` / `ic_camera_flip.svg` |
| Media Controls | `IC_MUSIC`, `IC_SKIP_PREV`, `IC_PLAY`, `IC_PAUSE`, `IC_SKIP_NEXT` | `ic_music.svg`, `ic_skip_prev.svg`, `ic_play.svg`, `ic_pause.svg`, `ic_skip_next.svg` |
| Notifications | `IC_BELL` | `ic_bell.svg` |
| Clipboard | `IC_CLIPBOARD` | `ic_clipboard.svg` |
| Commands / Terminal | `IC_TERMINAL` | `ic_terminal.svg` |
| Logs / Document | `IC_FILE_TEXT` | `ic_file_text.svg` |
| Themes / Palette | `IC_PALETTE` | `ic_palette.svg` |
| Settings | `IC_SLIDERS` | `ic_sliders.svg` |
| Link Transports | `IC_WIFI`, `IC_USB`, `IC_BLUETOOTH`, `IC_GLOBE`, `IC_LINK_OFF` | `ic_wifi.svg`, `ic_usb.svg`, `ic_bluetooth.svg`, `ic_globe.svg`, `ic_link_off.svg` |

## 3. Rules for Adding New Icons

1. Add the `24×24` `stroke-width="1.75"` SVG to `anchor-desktop/assets/icons/ic_<name>.svg` and register it in `anchor-desktop/src/ui/icons.rs`.
2. Add the matching `ImageVector` to `anchor/app/src/main/java/com/anchor/ui/AnchorIcons.kt` (and matching SF Symbol / vector on iPadOS).
3. Prefer icon buttons (`icon_btn` / `primary_icon_btn`) for universal media/file actions (`Prev`, `Play`/`Pause`, `Next`, `Open Folder`, `Open File`) so Desktop and Mobile look and feel identical.
