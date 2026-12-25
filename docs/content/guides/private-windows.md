+++
title = "Private windows"
description = "Keep a window out of screen shares and recordings with WindowOptions::private and set_window_private, and find out whether the system does it."
+++

A password list or a chat has no place in a screen share. A private window is left out of screen
shares, recordings and screenshots, where the system can do that.

`WindowOptions::private()` opens a window that is out of captures from its first frame.
`cx.set_window_private(id, private)` changes an open one and answers what came of it. The system
example has a button for it:

<!-- docs:snippet examples/system/src/lib.rs#private -->

<!-- docs:example system -->

The answer is a `CapturePrivacy`:

- `Hidden`: captures leave the window out.
- `Shown`: captures show it, because the app asked for that.
- `Unsupported`: captures show it, and nd can't change that on this system.

Tell the user that a window is hidden only when the answer is `Hidden`, and ask once the window is
open: while it opens, the answer is only what the system can do. To ask ahead of time, call
`nd::platform::has(Feature::PrivateWindows)`.

## What it covers

- Popovers and menus drawn in the window are hidden with it. A
  [floating window](windows-and-tabs.md#floating-windows) or a second window has its own setting.
- The tabs of a drawn [tab group](windows-and-tabs.md#window-tabs) share one OS window. It's
  hidden while any of its tabs is private.

## What works where

| System | Single windows | The whole app |
| --- | --- | --- |
| Windows 10 2004 and later | yes, with `SetWindowDisplayAffinity` (code written, not run) | open every window private |
| Dwerg | no, Wayland has no protocol for it yet | `private = true` under `[app]` |
| Other Linux desktops, macOS, web | no | no |

Before Windows 10 2004, a capture has a black window in its place.

With `private = true` under `[app]` in `nativedesktop.toml`, [packaging](packaging.md#linux) writes
`X-Dwerg-Private=true` into the `.desktop` file, and Dwerg hides every window of the app. The app
can't see that, so `set_window_private` still answers `Unsupported` there.
