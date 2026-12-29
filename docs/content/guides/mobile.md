+++
title = "Mobile"
description = "Run the same app on iOS, iPadOS, and Android: UIKit on iOS, GPUI with a Material 3 look on Android, and what each nd component becomes on a phone."
+++

An app's view tree runs on a phone or a tablet without changes. On iOS and iPadOS the default
backend is UIKit, the counterpart of AppKit on macOS, so the window is a real
`UISplitViewController` or `UITabBarController` with system bars, lists, and controls. Android
runs the GPUI backend with a drawn Material 3 Expressive look. The
[mobile example](../../../examples/mobile/src/lib.rs) is a tab bar over controls and overlays, an
inbox of 2,000 rows, a mailbox with a sidebar and an inspector, and a grouped settings form. The
same tree opens as a desktop window.

<!-- docs:example mobile -->

## What each target runs on

| Target | Backend | Look |
| --- | --- | --- |
| iOS, iPadOS | UIKit ([nd-backend-uikit](../../../crates/nd-backend-uikit/src/lib.rs)), the default | the system's own views |
| iOS, with the `gpui` feature and `ND_BACKEND=gpui` | GPUI on gpui's own iOS platform | `Preset::Ios`, drawn |
| Android | GPUI on [nd-gpui-android](../../../crates/nd-gpui-android/src/lib.rs) | `Preset::Material`, drawn |

The GPUI build on iOS runs the drawn look on a phone. It is behind a cargo feature, so a UIKit
app never links GPUI. The Android platform crate is ported from
gpui-mobile under the Apache License 2.0 (see its
[NOTICE](../../../crates/nd-gpui-android/NOTICE)), and
[nd-os-android](../../../crates/nd-os-android/src/lib.rs) adds the system bar colors and the app's
entry point.

## How the components map

On UIKit each component maps to the highest-level system component that does the same job, as
on AppKit. The top of each file in `crates/nd-backend-uikit/src` lists what maps to what.

| nd | UIKit |
| --- | --- |
| `scaffold()` | `UISplitViewController`: columns side by side on an iPad, one navigation stack with the system back button on an iPhone. The inspector is an inspector column on iOS 26 and a sheet on an iPhone. |
| `tab_view()` that fills the window | `UITabBarController`: the floating tab bar on an iPhone, the top tab bar that turns into a sidebar on an iPad. Each tab has its own navigation bar. |
| `tab_strip()` inside a screen | `UISegmentedControl`. Document-style strips (`TabStyle::Strip`) are left unmapped. |
| `toolbar()` | The window's `UINavigationBar`. Buttons are `UIBarButtonItem`s, and a top-level screen gets a large title. |
| `list()`, `table()`, `grid()` | `UICollectionView` on a list or grid layout, with the system's selection, swipe actions, and cell reuse. Row actions are swipe actions. |
| `source_list()`, `source_tree()` | A `UICollectionView` list in the sidebar appearance. |
| `form()` | An inset grouped `UICollectionView` list, the layout of Settings. A row's control is the cell's trailing accessory. |
| Controls | `UISwitch`, `UISlider`, `UIStepper`, `UISegmentedControl`, `UIButton` (with a `UIMenu` for `select`), `UITextField`, `UITextView`, `UIDatePicker`, `UIColorWell`. A `checkbox` is a button with a checkmark circle, since iOS has no checkbox. |
| Overlays | A popover stays a popover on an iPhone, a panel is a sheet with medium and large detents, a cover fills the screen. |
| `Alert` | `UIAlertController`. |
| Context menus | The system context menu on a long press, or an action sheet when the app opens a menu from a tap. |
| Open and save dialogs | `UIDocumentPickerViewController`. |
| `glass()` | `UIGlassEffect` on iOS 26, a system material blur below that. |
| `command_palette()` | A sheet with a `UISearchController` over a table of the app's rows. |
| `toast_overlay()` | A drawn glass capsule above the safe area and the tab bar, since iOS has no toast. |

Scrolling content (a form, a list) runs under the bars, which inset it and track its scrolling.
Text uses Dynamic Type fonts, and composed content reads the Dynamic Type sizes as tokens, so it
follows the user's text size. A hardware keyboard drives the app's key bindings as
`UIKeyCommand`s, and the app's menus become the iPad menu bar.

The tab bar in the example is a plain `tab_view`:

<!-- docs:snippet examples/mobile/src/lib.rs#tabs -->

The settings page is a `form()`. On an iPhone it reads as a Settings screen, and on a desktop it is
the platform's own form:

<!-- docs:snippet examples/mobile/src/lib.rs#settings -->

## The drawn phone looks

On Android, and on iOS under GPUI, the backend draws the same vocabulary with
[`Preset::Material`](../concepts/theming.md#presets) or `Preset::Ios`. The window fills the screen:
there are no window controls and no drag region. Layout follows Material 3's window size classes
(`SizeClass` in [look.rs](../../../crates/nd-backend-gpui/src/forms/look.rs)): compact below 600
wide, medium from 600, expanded from 840.

- Tabs: Material puts them in a navigation bar along the bottom of a compact window and in a
  navigation rail on the leading edge from 600 wide. The iOS look uses a floating tab bar.
- Sidebar: in a compact window the sidebar of a `scaffold()` leaves the row. Material shows it as a
  drawer over the content, and the iOS look makes it the root of a navigation stack that pushes the
  content.
- Alerts are drawn in the phone style of each look.

## Make an app phone-ready

The app is a library with a small `main.rs`, which is what `nd new` writes. The library builds as a
`cdylib` too, because Android loads the app as a shared library:

```toml
[lib]
crate-type = ["lib", "cdylib"]
```

The library exports the Android entry point with `nd::android_main!`, which runs the same body as
the desktop `main`:

<!-- docs:snippet examples/mobile/src/lib.rs#android -->

On iOS the binary from `main.rs` is the app, as on the desktop.

To branch, ask `nd::platform::has(Feature)`, which answers for iOS and Android too.
`nd::platform::target().is_mobile()` is true on both:

<!-- docs:snippet examples/system/src/lib.rs#has -->

On iOS `has` is true for `FileSystem` (the app's sandbox), `Threads`, `Clipboard`, and
`NativeOnlyWidgets` (a native widget's `uikit` implementation). Android has the first three. Every
other feature is false on both, `MultiWindow` included. A phone has one full-screen window: on iOS
a second window opens as a sheet over the first, and on Android the backend draws every window
into the activity's one window.

Leave safe areas and the keyboard to the backend. UIKit lays content out inside the safe area and
above the keyboard's layout guide, and on Android nd-gpui-android reads both as window insets.
`window_controls()` draws nothing on a phone, so the hello example's placed controls need no
branch:

<!-- docs:snippet examples/hello/src/lib.rs#controls -->

## Run it

```sh
nd run --ios                   # UIKit, in the iOS Simulator
nd run --ios --gpui            # the GPUI backend instead
nd run --ios --device <name|udid>
nd run --android               # an APK over adb
```

`nd run --ios` builds the app for `aarch64-apple-ios-sim`, wraps it in an ad-hoc signed `.app`
under `target/nd/ios/<package>/`, boots the simulator if it is not running, installs the app,
and launches it with its output on the terminal. `--device` takes a simulator name or UDID; the
default is the booted simulator, else the first iPhone. `--gpui` builds with `nd/gpui` and launches
with `ND_BACKEND=gpui`. `--release` and `-p <package>` work as in the other commands. The
simulator is the only iOS target: there is no code signing or install path for a physical iPhone
yet.

`nd run --android` builds the library for `aarch64-linux-android` with the NDK's clang, puts it
into a generated Gradle project around `NdActivity`, assembles an APK, installs it with adb,
launches it, and follows its log. `--device` takes an adb serial. It needs an Android SDK
(`ANDROID_HOME`) with platform 35 and platform-tools, an NDK, Gradle, and JDK 17.
`nd doctor --android` lists what is missing.

Android is the least finished target. The platform crate type-checks for `aarch64-linux-android`,
but a full app build needs the Android NDK (the `ring` crate's C build), and no app has been
linked or run on a device or emulator yet.

[rust-toolchain.toml](../../../rust-toolchain.toml) lists the mobile targets, so rustup installs
them with the toolchain. The UIKit conformance tests run in the simulator through
`cargo test -p nd-backend-uikit --target aarch64-apple-ios-sim` (see
[testing](../tooling/testing.md)).

## Preview the phone looks on a desktop

A GPUI build on the desktop draws either phone look with `ND_PRESET`:

```sh
ND_PRESET=material cargo run -p mobile                              # Linux, Windows
ND_BACKEND=gpui ND_PRESET=ios cargo run -p mobile --features gpui   # macOS
```

Resize the window across 600 wide to see the tabs move between the bottom bar and the rail, and
the sidebar fold into a drawer. The AppKit and UIKit backends ignore `ND_PRESET`.

## Not there yet

- On iOS, video and the rest of the media family, `webview()`, the terminal, drag and drop,
  document-style tab strips, and sharing have no UIKit mapping. A component without one is a plain
  container with one dev warning per kind.
- The nd-system services (notifications, credentials, media session, audio, updates, tray) are
  not available on mobile, and `has(..)` says so.
- `nd package` builds installers for the desktops only. There is no IPA or AAB output.
