+++
title = "Overlays"
description = "Popovers, panels, tooltips, context menus, the command palette, and toasts: how they open and close, and why a click inside one never reaches the page or button under it."
+++

An overlay is an element in your tree that floats above its anchor. To show it, render it. To
hide it, stop rendering it. While it's open, the framework guarantees what happens to input.

<!-- docs:example overlays -->

## The three kinds

`popover(id)`, `panel(id)`, and `tooltip()` come from the prelude. Each one is a container: add
children as content, and size it with the usual style methods. An overlay takes no room in its
parent's layout. Its parent is its anchor, so it closes with the anchor's subtree.

| Element | Placed | Outside presses | Use |
| --- | --- | --- | --- |
| `popover(id)` | Below its anchor (`.placement(..)` moves it) | Close it, and are consumed | Menus of controls, pickers |
| `panel(id)` | Over the window, near the top | Consumed, and the panel stays | Sheet-like forms, quick pickers |
| `tooltip()` | Above its anchor | None, because it takes no input | Hints |

Those are the default modalities. To change one, call `.modality(..)` with `Modal`,
`LightDismiss`, or `Passive`. `Placement` is `Below`, `Above`, `Leading`, or `Trailing`. Panels
ignore it.

A popover hangs off the element that it's a child of:

<!-- docs:snippet examples/overlays/src/main.rs#popover -->

A panel uses the same call. Because a panel is modal, the rest of the window stays out of reach
until the app drops it:

<!-- docs:snippet examples/overlays/src/main.rs#panel -->

Most controls have a shortcut for tooltips, such as `.tooltip("Command palette")` on a button or
an icon button. Use the `tooltip()` element when the hint needs content of its own.

## Closing

You decide when an overlay closes. An overlay never removes itself. It reports
`Dismissed { reason }` to `on_dismiss`, and you stop rendering it. The reason is `Escape`,
`OutsidePress`, or `Deactivated` (the app lost activation). In the example, both handlers clear a
flag and call `cx.notify()`.

An overlay also closes when its anchor leaves the tree. It doesn't close when focus moves between
your own windows.

Every overlay that isn't passive is a focus scope. Opening it saves focus, and closing it hands
focus back. A modal overlay traps Tab. An Escape press that nothing inside handles closes the
innermost overlay.

## Context menus

`menu_button(id, icon, build)` opens the menu at the button's bottom edge. GPUI flips it
above the button when there is too little space below and more room above. Return
`menu.above()` from the builder to open it from the top edge of a button in a footer.

`.context_menu(build)` on any element adds a native menu that opens on right-click or Control-click.
On Linux, Windows, and the web, the Menu key and Shift+F10 open the menu of the focused element, or
of the nearest element around it that has one. In a list, they open the current row's menu. A row
out of view scrolls in first, and then only its own menu opens. A key binding or focused control
that uses the key takes precedence. The closure runs when the menu opens, so the items can depend on
the current state.

Each item dispatches an action, which starts at the focused element and goes outwards, as from a key
binding. A right-click doesn't move the focus, so the element with the menu is often not on that
path. Put the `on_action` handlers on the window's root element.

<!-- docs:snippet examples/overlays/src/main.rs#menu -->

`item_destructive` marks an item as destructive, and `submenu` nests a menu. On macOS, the menu is
an `NSMenu`. On other platforms, it's a drawn menu in the overlay layer. Notes attaches one to each
row of its list in [note_list.rs](../../../examples/notes/src/note_list.rs).

`heading` titles the items under it, up to the next separator. A `MenuItem` with `.checked(on)` is a
toggle, and with `.radio(on)` one choice of several.

`.app_icon(name)` puts an app's icon before a label, from the `Icon=` of its desktop file: a name in
the icon theme, a Flatpak export or an absolute path. The theme's generic app icon stands in for a
missing one. `.image(..)` takes a `MenuImage::Themed(name)` or any `ImageSource`. The picture is
16 px and keeps its own colors, so save it for things that have one, such as apps and files. GNOME
shows no icon beside a plain command, so `Icon` symbols set on an item stay hidden on Adwaita.

On Adwaita, a menu follows GTK. A submenu takes the place of the menu, under a row that leads back,
and opens by a click, Enter or Right. Escape closes the whole menu, and Space changes a toggle
without closing it. On the other presets, a submenu opens beside its row when the pointer rests on
it, and Escape closes one level.

`buttons` adds a row of small icon or emoji buttons, such as the quick reactions at the top of a
message's menu:

<!-- docs:snippet examples/gallery/src/message.rs#menu-buttons -->

Each button has a name for screen readers and tooltips. Left and Right move along the row, Up and
Down leave it, and Enter runs the button. `selected` makes a button a toggle, filled while it is
on, and `enabled(false)` dims it. In every drawn menu, Home and End go to the first and last item,
and Tab and Shift+Tab step through all of them. As in GTK, a shortcut without a modifier that is
shown beside an item, such as Delete, doesn't run the item while the menu is open.
An `NSMenu` has no such row, so macOS shows a submenu with the row's name and a titled item per
button.

## Emoji picker

`emoji_picker(id)` opens an emoji picker at the element with that `.id(..)`, and
`emoji_picker_at_menu()` opens one in the place of the context menu whose item was chosen:

<!-- docs:snippet examples/gallery/src/message.rs#picker -->

This handler answers a menu item, so it belongs on the window's root element too.

The callback runs once, with the emoji in the chosen skin tone, or with `None` if the picker
closes without a choice. Linux, Windows, and the web draw the picker: GNOME's emoji chooser
layout on Adwaita, the Windows emoji panel's on Fluent. It has categories, the emoji used last,
and skin tones. Typing searches, the arrow keys move through the grid, Tab changes the category,
and Up from the top row reaches the skin tones. macOS opens the system Character Viewer at the
same place, which positions itself and ignores `.placement(..)`. When the user closes it, the
callback gets `None` and the focus goes back to where it was.

`.selected(emoji)` takes the emoji the app has now, or `None`. The picker opens on it and shows it as
selected. If the user chooses it again, the callback gets the same text you passed, so you can
compare the two and remove the reaction. The Character Viewer on macOS can't show a selection, but
the callback works the same.

`.recents(list)` shows your app's own recent emoji under **Recently Used**, in the order you give,
such as by how often each one is used. Without it, the picker shows the list that all nd apps share.
With it, a pick isn't added to that shared list. The Character Viewer on macOS keeps its own.

A dialog, palette, or overlay that opens while the picker is up closes it, with `None`.

To close an open context menu or emoji picker from code, call `window.dismiss_menus(cx)`, or
`nd::chrome::dismiss_menus(cx, window_id)` where you have only the window's ID. Use it when the
thing they were opened for is no longer valid. No menu item runs, and the picker's callback gets
`None`. Tooltips, popovers and the lists of selects and combo boxes stay open. On macOS, the
Character Viewer itself stays open, because only the
user can close it. It doesn't cover the picker a text area opens at its caret.

On Linux, Windows, and the web, a menu from `.context_menu(..)` closes by itself when its element
leaves the window, such as a message that was deleted. So do the menus of source list rows and tabs,
and a picker that opened in place of any of them. A list row that only scrolled out of view still
counts as there. A source list row whose parent collapsed doesn't. A picker opened at an element with `emoji_picker(id)` stays, because the element can be a
button that shows only on hover.

A text area opens the picker at its caret with `text_area(..).emoji_picker(..)`.

## Place something at an element

`nd_components::services::show_context_menu(cx, window_id, node, x, y, menu)` counts `x` and `y` from the element's own top-left
corner, so `(0., height)` hangs the menu under it.

`cx.node_with_id(window, id)` returns the node and its frame, but the frame's origin is relative to
the element's parent. Use only its size. For bounds in the window's coordinates, look the node up in
the semantic tree: `cx.semantic_window(window)?.root.find(node)?.bounds`.

## Held keys

A key that repeats because the user holds it down moves the highlight, but it never chooses
anything in a drawn menu, alert, emoji picker, or command palette. Enter held on a menu item runs
the item once and doesn't confirm the alert that the item opens.

It works the other way too. The Return, Space, or Escape that closes a menu, alert, picker, or
palette doesn't reach the field under it until the user lets go and presses it again.

A Return or a click that the user made before an overlay was on screen does nothing in it. See
[Input that waited](../concepts/actions-and-keys.md#input-that-waited).

In an alert, Return presses the first plain button, or Cancel when the only other choice is
destructive. When every button is destructive, it presses nothing. To give Return to a destructive
button, name it with `.default_button(index)`.

Escape presses Cancel. In an alert without one, it presses the only button that isn't destructive,
such as a single OK. When there is no such button or more than one, as with Save and Don't Save, it
does nothing, so give those alerts a Cancel.

The callback of an alert gets `AlertResponse::Button(index)` for the button the user pressed. It gets
`AlertResponse::Dismissed` if the alert ended without a press, such as when its window closed.

Return held down in a text field or composer submits once. On the web, an on-screen keyboard doesn't
report that a key is held, so each repeat of its Return key submits. On X11, some input methods take
the Return that commits a candidate and send its repeats on without a time. If the user keeps that
Return held down, the text can submit once.

## Input never leaks

Input inside an overlay (a press, a scroll, or a hover) never reaches what's under it. That
includes native views, such as a `WKWebView`, a CEF view, or a GPU surface. The example puts a
native button and a live web page under every overlay and counts the input that each one
receives. The gate fails if a count changes.

How the framework enforces this depends on the OS:

- macOS: Each overlay is its own window above the owner, so the window server routes input, and
  nothing relies on hit-testing inside one window. This matters for hover. Tracking areas fire
  for covered views, so an overlay drawn inside the window would still make a web view's
  `:hover` flicker. Popovers are `NSPopover`. Panels and tooltips are borderless child panels
  that never become key, so the owner keeps its key chrome and keys keep reaching nd's dispatch.
  While any overlay is open, one event monitor applies the outside-press and Escape rules.
- Linux, Windows, and web: Overlays draw in GPUI's deferred layer, above their parents, with a
  transparent backdrop that consumes presses. A light-dismiss backdrop lets scrolls through.
  Gesture hit-testing starts inside the topmost overlay or hits nothing.

On every OS, a press outside a light-dismiss overlay closes it and is consumed, release included.
The element under the pointer sees nothing. macOS menus already behave this way.

Declared accelerators run through the main menu before the window's views, so an embedded page
can't swallow a shortcut while an overlay is up.

Native surfaces that the OS composites above GPUI (WebView2, WPE) aren't covered yet. They need
either the overlay composition surface under `nd-gpui/fast` or a child popup window, which lands
with those engines. For details, see [webview](webview.md). The leak gate runs on macOS and on
Hyprland.

## Command palette

`command_palette(id)` is a glass card near the top of the window with a text field, ranked
rows, and keyboard navigation. It's a controlled element: you pass the open flag, the query, and
the rows, and you react to the events. Notes puts it in the scaffold's overlay slot:

<!-- docs:snippet examples/notes/src/app.rs#palette -->

Rows are `palette_item(id, title)` with `.subtitle`, `.icon`, `.hint` (a shortcut label), and
`.completion` (the text that the field completes inline when the query is a prefix). Notes ranks
notes first and commands second, so a title that starts with the query offers itself. The palette
shows exactly the rows you give it, in order. You do the filtering, and
[`fuzzy.rs`](../../../crates/nd-components/src/fuzzy.rs) has the ranker that notes uses.
When nothing matches, `on_submit` fires with the typed text.

For a palette named `switcher`, use `get_by_test_id("switcher.search")` to locate the search
box. On GPUI its bounds follow the field in the open card.

## Toasts

`toast_overlay(id)` shows one window's toasts at the bottom, one at a time. You own the list:
append a `toast(id, title)` to show one, and remove it when `on_dismiss` fires.

<!-- docs:snippet examples/gallery/src/lib.rs#toasts -->

A toast goes away after 5 seconds. `.persistent()` keeps it until it's dismissed, `.timeout(..)`
changes the time, and `.action("Undo")` adds one button. A click on that button arrives at
`on_action` before the dismissal. A `.high_priority()` toast interrupts the one on screen, which
is dismissed with the reason `Interrupted`. Normal toasts queue in order.

The gallery has a page for the palette and a page for toasts.
