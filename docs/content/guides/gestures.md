+++
title = "Gestures"
description = "Tap, double tap, long press, and drag; trackpad pinch, rotate, and page swipes; momentum scrolling, haptics, and the focus rules that go with them."
+++

Gestures are handlers on elements, such as `.on_tap(..)` and `.on_pinch(..)`. Where the OS has
native recognition (macOS), the framework uses it. Elsewhere,
[`nd-gesture`](../../../crates/nd-gesture/src/lib.rs) does the recognition. Either way, your
handler gets the same event type, always on the UI thread and never from inside a native callback.

<!-- docs:example notes -->

## Pointer gestures

| Handler | Event | Notes |
| --- | --- | --- |
| `.on_tap` | `TapEvent { position, count, modifiers }` | A primary-button press released in place |
| `.on_double_tap` | `DoubleTapEvent { position, modifiers }` | When it's set, a single tap waits out the double-click interval |
| `.on_long_press` | `LongPressEvent { position, phase }` | Fires after 0.5 s without movement |
| `.on_drag` | `DragEvent` | Any direction. For one axis, use `.on_drag_axis(axis, ..)` |
| `.on_middle_click` | `MiddleClickEvent { position, modifiers }` | The middle button released in place |
| `.on_navigate` | `NavigateEvent { direction }` | Back and forward mouse buttons, a two-finger page swipe on Linux and a three-finger swipe on macOS |

A press is a tap until it moves more than 4 points. After that, a drag can claim it. Positions
are in window coordinates.

`modifiers` is a `KeyModifiers { shift, control, alt, platform }` with the keys held at the
press (a drag's at each event). `modifiers.secondary()` is Command on macOS and Control
elsewhere: the key that adds to a selection or opens a link in a new tab.

`.on_navigate` goes to the innermost element under the pointer that has one, so a handler on the
window's root hears every back and forward press in that window. `direction` is
`SwipeDirection::Back` or `Forward`, the same type as a page swipe's.

Phased events carry a `GesturePhase`: `Began`, `Changed`, `Ended`, or `Cancelled`. Treat
`Cancelled` as undo. It means that another recognizer won the press, the OS took the pointer, or
a swipe fell short, so remove whatever you previewed on `Began` and `Changed`. A drag's `Ended`
carries `velocity` in points per second, for a fling.

<!-- docs:snippet examples/scroll/src/gestures.rs#handlers -->

Wire one handler per gesture:

<!-- docs:snippet examples/scroll/src/gestures.rs#wiring -->

This `Pad` lives in the scroll example so that CI compiles it. The benchmark window doesn't open
it.

### Nested recognizers

When elements are nested, their handlers don't both fire for one press. The innermost recognizer
that claims the press wins, and ties go to the innermost one. An inner tap and an outer drag
never both fire for one press: the tap claims it on release, and the drag claims it once the
pointer passes the slop.

## Drag and drop

`.draggable(DragItem::new(kind, id))` makes an element a drag source, and
`.accepts_drops([kind])` makes any element a target. A target hears `DragOver` as the drag
enters, moves and leaves, and `Dropped` on the release. Both carry the position, the target's
`slot` and the `modifiers` held, which is how a target tells a copy from a move. The source
hears `DragEnded` with the outcome. `DragItem::many(kind, ids)` carries several ids, as a list
dragging its selection does.

`.outline_drops()` on a target outlines it while a drag would drop on it, so the user sees where a
release goes. `.refuses_drops(|item| ..)` turns a drag away before that: nothing is outlined,
nothing opens and a release does nothing. A folder refuses itself that way. Lists, source lists and
tab strips have `refuses_drops` too, with the row or slot the drag is on.

What comes under a pointer at rest, because rows were added or the page changed, takes a drop only
once the window shows it outlined. A release before that does nothing.

A release can also fall between a change in the window and the frame that shows it. nd cannot tell
whether the outlined target still leads to the same place, so the drop does nothing unless the target
says where it goes: `.drop_destination(path)` on the view of a folder, on an element or a list. While
the name is the one outlined, the drop lands. In the handler, drop into `e.destination`, which is that
name. Never look up the folder the window is in: it can have changed since the user saw the outline.
A target that has a name and no outline takes a drop only if the screen showed it at the pointer, under
that name, too. With neither, nd takes it to lead to one place, as a drop zone over the whole window does,
and the drop lands.

Files dragged in from a file manager are a `DragItem` of kind `DragItem::FILES` whose `ids` are the
paths, so a target taking `DragItem::FILES` takes them with the same hover and the same `Dropped`.
`left_out` counts what the other app dragged along that is no local file or has a name that is not
UTF-8: tell the user when it is not 0. `ids` is empty when nothing dragged along is a local file, as
with a link from a browser: the drag still reaches the target, so never index into `ids`. A drop that no
target takes still reaches `FileDrop` (see [system](system.md)).

Text dragged in from another app, such as a selection in a browser, is a `DragItem` of kind
`DragItem::TEXT`. A target taking that kind hears the drag like any other, with an empty `id`: the other
app hands its text out at the drop, so `Dropped` arrives once it is read, with the text in `e.item.id`.
Text that does not come arrives nowhere. The other app keeps its text, so `e.action` is always `Copy`.

```rust
div().id("notes").accepts_drops([DragItem::TEXT]).on_drop(cx.listener(|this, e: &Dropped, _, cx| {
    this.add_note(e.item.id.clone());
    cx.notify();
}))
```

Text fields need none of this: a drop goes in at the pointer, where the caret shows during the drag, and
undoes in one step. It replaces the selection only when dropped inside it. A secure, read-only or
disabled field takes no text, and neither does what the field lies in.

A file manager offers its files as text too. Such a drag is one of files wherever something under the
pointer takes files, and one of text over a target or a field that takes only that. So a file dropped on a
plain text field goes in as its path, and `FileDrop` does not hear of it. A link names no file, so it is
text wherever text is taken.

Text comes from other apps on Wayland and X11. On macOS the native fields take it by themselves and
elements hear nothing of it; on Windows nothing takes it yet.

On Wayland the app the files come from can take a while to name them, and the user can let go
before it has. Targets show their outline meanwhile. The drop belongs to what was under the pointer at the release: `Dropped` arrives
there once the files are known, or nowhere when that element, row or window has gone by then.
Where the drop goes can depend on what the window shows (the folder a list is on), so an app
that navigates uses `.on_drop_files(|e, files, ..| ..)` instead. It runs at the release; read the
destination there and leave the rest to `files.then(window, cx, |item, answer, ..| ..)`. The files
have ten seconds from the release to arrive; `files.if_lost(|window, cx| ..)` runs when they do not.

`WindowOptions::takes_file_moves()` tells the other app that its files may be moved. The drop's
`modifiers` then say what was asked for: `control` for a copy, which is also what a source that only
lets its files be copied gives. The other app may delete files it hears were moved, so it hears that
only once `answer.taken()` is called: call it when your move is done, and drop the answer when the
files stay or you copied them on your own account. A target that does the same whatever keys are
held says so: `.drop_action(|item| Some(DropAction::Move))` on a trash. The pointer and the other
app then show a move under Control too. `None` leaves it to the keys. `e.action` says what was
agreed: it is `Copy` where the source lets its files only be copied, and a trash then leaves them
where they are and calls `cx.decline_drop()`. Lists, source lists and tab strips have `drop_action`
too, with the row or slot the drag is on. The other app never hears of a move when something of the
drop was left out. No answer within ten seconds counts as files that stayed, and so does a drop that
only `FileDrop` or a text area heard of. A plain `.on_drop` handler takes the files by running.
Without `takes_file_moves()` a drop on Linux and Windows is always a copy to the other app, and its
`modifiers` are empty. On Windows and X11 the other app sees the move while the files are dragged
and hears after the drop that it has nothing to delete, whatever the answer. On macOS a target that
moves shows it in any window, except while Option is held: AppKit then allows nothing but a copy.

Lists, source lists and tab strips take drops on their parts. A list's drop names the row under
the pointer (see [virtualization](virtualization.md)). `source_list(..).drops_onto_rows()` lands
a drag over the middle of an item on that item, with the item outlined and `slot.on` naming it;
above and below the middle it lands between items as before. `tab_strip(..).accepts_drops(..)`
names the tab under the pointer in `slot.on`, outlined on the GPUI backend.

`.lift_on_drag()` on a draggable element lifts a picture of it as the drag starts, as Finder
lifts an icon: a snapshot a little larger than the element, with a shadow, that follows the
pointer across the window and over other windows. The element stays in place, so dim it while
it is dragged. When the drag ends the picture shrinks into the target that took it, or settles
back onto the element on Escape or a release nothing takes. Under reduce motion it only fades.
A picture is the element as it was when the drag lifted, so it still lands after a drop removes
the element. `tile_grid(..).fixed_order()` uses it: a sorted grid's tiles drag out to folder
tiles and sidebar rows without reordering.

`.on_spring_load(|e: &SpringLoaded, ..| ..)` on a target, a source list or a list opens it when a
drag rests over it for `SPRING_LOAD_DELAY` (0.7 s, half a second on Adwaita): navigate into a folder
tile, expand a sidebar folder. It fires once per stay, and again only after the drag leaves and
comes back. What comes under a pointer at rest, because the folder opened or the list was sorted,
does not open until the pointer has moved over eight points, though a drop does land on it. On a
source list each row is its own stay, named in `e.slot`. A list's handler gets the row's key. A target
never hears a drag of itself or of an element inside it. When the folder replaces the page the drag
came from, the drag carries on from the window's pointer and still drops. On the GPUI backend a drag
held within 30 points of the edge of a scroll view, a list or a source list scrolls it that way,
sideways too.

Rows of a list drag files out of the app with `.drag_out_files(..)` (see
[virtualization](virtualization.md)). `div().drag_out_files(paths)` does the same for a single
element. The drag's picture is the element as it looks in the window, 192 points at most. The files of
an element are copied to where they are dropped. Add `.gives_file_moves()` to let a file manager move
them, as it can the files of rows.

## Trackpad gestures

`.on_pinch` delivers `PinchEvent { scale, phase, position }`. `scale` is a multiplier, so the
handler is `zoom *= event.scale`. The notes editor zooms its text this way and plays a haptic when
the zoom crosses 100%:

<!-- docs:snippet examples/notes/src/editor.rs#pinch -->

- `.on_rotate` gives `RotateEvent { degrees }`, the change since the last event. Counterclockwise
  is positive.
- `.on_swipe_page` gives `SwipePageEvent { direction, progress, travel, phase, end }` for a
  two-finger horizontal swipe between pages, `Back` or `Forward`. `progress` runs from 0 to 1
  while the fingers track, and `travel` is the same movement in points, positive to the right.
  `Ended` means that the swipe committed, and `Cancelled` means that it fell back.
  On macOS, it follows the user's **Swipe between pages** setting.
- The last `SwipePageEvent` says in `end` how the swipe finished: `SwipeEnd::Committed`,
  `FellShort` when the fingers lifted too early, or `Cancelled` when the gesture was taken away.
  An app with a shorter distance of its own can act on `FellShort` by its `travel`, and never on
  `Cancelled`. AppKit doesn't tell the last two apart, so macOS reports both as `Cancelled`.
- On X11, xf86-input-synaptics never reports that the fingers lifted. There a swipe ends a tenth of
  a second after the motion does: a row swipe is released where it stands, and a page swipe short
  of half the width is `FellShort`. One past half is `Cancelled`. After a pause has run a row's
  action, rows and pages take no swipe until the pointer moves, because the fingers can still be
  down. With a driver nd doesn't recognize, a swipe that pauses without a stop is `Cancelled`.
- `.on_force_click` is a deep press on a Force Touch trackpad. `.on_smart_magnify` is the
  two-finger double tap.

| Gesture | macOS | Wayland | X11 | Windows and web |
| --- | --- | --- | --- | --- |
| Pinch | Yes | Pointer gestures | XI 2.4 | Where GPUI reports it |
| Rotate | Yes | Pointer gestures | XI 2.4 | No |
| Page swipe | AppKit | Two-finger scroll | Smooth touchpad scroll | Where GPUI reports precise scrolling |
| Force click and smart magnify | Yes | No | No | No |

### Linux navigation

Put `.on_navigate` on the view that owns the history. In a split window, put it on the content
pane to keep the sidebar still. As two fingers scroll sideways, the pane follows them. Lifting
commits one navigation or returns the pane to its starting point. The handler chooses what to
show next.

To draw both pages during the transition, use `.on_swipe_page` on that view. It takes precedence
over the built-in transition and reports progress throughout the swipe. Change history only on
`Ended`. The mouse buttons still reach `.on_navigate`.

Three- and four-finger swipes stay with the desktop. A compositor may reserve other gestures
too, so give each action a button or a key as well.

## Scrolling

`div().overflow_y_scroll()` (and `overflow_x_scroll`, `overflow_scroll`) makes a scroll view.
On macOS, it's an `NSScrollView` with native momentum and elastic overscroll. On the GPUI
backends, the framework handles momentum and the response at an edge.

Use `.scrollbar_policy(ScrollbarPolicy::External)` to hide both indicators while keeping wheel
and touchpad scrolling. The default is `Automatic`. Adwaita leaves a horizontal strip under
58 px tall or a vertical view under 58 px wide clear of the overlay so its buttons stay usable.
Click the Adwaita scrollbar track to move the thumb to the pointer and start dragging.
Shift-click moves one page. Fluent moves one page on a plain click.

- Momentum decays exponentially. Linux uses GTK's friction of 4 per second. Other platforms
  retain 0.998 of the velocity per millisecond. The path is the same at 60 Hz and 240 Hz.
- On Linux with Adwaita, pushing past an edge with a touchpad or touchscreen leaves the content
  in place. A glow grows along that edge and fades when you lift your fingers. A fling that
  reaches the edge does the same. A mouse wheel briefly lights the edge and the glow starts to
  recede 50 ms after the last notch. An axis that fits shows no glow.
- On backends with elastic scrolling, the rubber band uses `x * d * c / (d + c * x)` with
  `c = 0.55`. A critically damped spring brings the content back.

Linux follows the desktop's natural scrolling setting. On Wayland, finger scrolling keeps
fractional pixel deltas and lift ends the scroll. Resting a finger on the touchpad stops a fling
when the compositor supports hold gestures (pointer gestures version 3).

On X11, a smooth scroll from an identified touchpad ends when the driver reports zero motion
on both scroll axes. After 100 ms without a stop or another delta, nd settles the scroll without
flinging or turning a page. Motion below the axis lock threshold carries over to the next
delta over the same target. XWayland can combine the touchpad and mouse into a single pointer.
When it does, nd treats scrolling as wheel input, so it never turns a page. Use native Wayland
for two-finger page swipes in that session.

With reduced motion, Linux skips flings, rubber-banding and the built-in page slide. Adwaita
shows the glow during the pull and clears it on release. Wheel notches skip the glow.
A custom page handler still gets progress and the final outcome.

Lists scroll the same way. For details, see [virtualization](virtualization.md).

### Who gets a scroll

A two-finger scroll locks to an axis after 8 points. After the lock, the innermost consumer of
that axis wins: a scroller with room, a row swipe, or a page swipe. So a row swipe inside a
vertical list never fights the list, and a horizontal scroller inside a vertical one keeps its
own axis. On Linux, a shelf takes a horizontal swipe only if it can scroll in that direction.
At the first card a back swipe reaches the page. At the last card a forward swipe does the
same. When no page or outer view takes the swipe, the shelf can show the edge glow.
Reversing direction after the axis locks keeps the swipe with its original owner.

A row of lists wider than the window, as a column browser lays them out, is an `h_flex` with
`overflow_x_scroll()` around fixed-width, `flex_shrink_0()` columns. A sideways wheel or swipe
scrolls the row and an upright one scrolls the list under the pointer.

### Scrolling into view

`window.scroll_into_view(cx, "column-3")` (or `cx.scroll_into_view(window_id, id)`) scrolls
every scroll view around the element given that id until it shows, the nearest edge first, and
a list to the row holding it. It takes effect in the window's next frame, with that frame's
layout, so you can add an element and scroll to it in the same update. Nothing happens when that
frame has no element with the id or nothing around it scrolls. A list mounts only the rows near its viewport, so reach an unmounted row with the
list's `scroll_to` or `jump_to` first. Automation's `scrollIntoView` does the same. On macOS
it's `scrollRectToVisible:` on the element's view.

### Row actions

Swipe actions on list rows come from the list (`list(..).row_actions(|key, cx| ..)`) instead of
a gesture handler. macOS builds them from the table's delegate, and the API is shaped so that a
misuse doesn't compile. `RowActions::swipe_to_act` makes the swipe itself the action, such as a
swipe on a message that replies to it. For the examples, see
[virtualization](virtualization.md#selection-activation-and-row-actions).

## Haptics

`cx.haptic(Haptic::Alignment)` plays a trackpad haptic timed to the frame being drawn.

| Haptic | Use |
| --- | --- |
| `Alignment` | Something snapped, such as a guide, a detent, or a zoom reaching 100% |
| `LevelChange` | A discrete threshold, such as a full-swipe point or a stepper |
| `Generic` | Anything else |

macOS has no custom waveforms, so these values map onto the three `NSHapticFeedbackManager`
patterns. The call does nothing on other operating systems and on trackpads without Force Touch,
so you can call it without checking.

## Overlays and gestures

Gesture hit-testing starts inside the topmost overlay, or hits nothing. A tap on a popover never
reaches a handler underneath it. For details, see [overlays](overlays.md#input-never-leaks).

## Focus and keyboard

The framework applies these rules for you:

- Return activates the window's default button, which is the first one in tree order inside the
  innermost focus scope. Losing focus never activates anything. A multi-line editor keeps Return
  for itself with `.takes_return()`.
- Tab moves through focusable elements in tree order, or in `.tab_index(n)` order.
  `.tab_stop(false)` leaves an element out of the Tab order, and code can still focus it.
- A focus scope saves focus when it mounts and gives it back when it unmounts. A trapping scope
  keeps Tab inside it. Popovers, panels, and sheets are scopes.
- Escape closes the innermost overlay, unless something inside handled the key first.
- Focus rings show for keyboard focus and not for pointer focus.
- Declared accelerators run before an embedded page sees the key, so a web view can't swallow
  Cmd-T.

Text fields are `NSTextField` and `NSTextView` on macOS and GPUI's text input on other platforms,
so IME composition goes through each platform's own path.
