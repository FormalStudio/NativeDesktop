+++
title = "Components"
description = "The built-in components by group: which ones are the OS's own control on macOS, which ones nd draws, and where to see each one."
+++

Every component is a function that returns an element, such as `button(..)`, `source_list(..)`,
or `switch(..)`. Each one maps to the OS's own control where one exists, and to a drawn
implementation everywhere else, with the same props and events, so you write your app once. The
[component reference](reference.md) lists every constructor and builder method, generated from
`crates/nd-components`. This page is a map of what exists.

The Gallery shows one page per component. Select a component in its source list, or press
`secondary-K` to open the command palette:

<!-- docs:example gallery -->

## Navigation

- `command_palette`: a Spotlight-style palette. The app owns the query and the items, and does the
  filtering. Each keystroke reports the query. On macOS, it's a glass card over the window.
- `source_list` and `source_tree`: sections of items with icons, badges, and per-row actions. On
  macOS, they're an `NSOutlineView` in source-list style, so open branches survive updates.
  Drawn, a folder opens and closes as a drawer and the selection slides between rows (see
  [Motion](../guides/motion.md#source-lists)).
  `.meter(0.62)` on an item draws a capacity bar under its title, as Files shows a volume's used
  space. The bar spans the row's text column from the title's start, with the badge and actions
  on the title's line, so every meter in a list has the same length. macOS's sidebar has no such
  bar, so there it shows nothing. `.caption("120 GB free")` puts a second, smaller line under the
  title; with a meter the row grows to fit the caption over the bar ("120 GB free of 500 GB" over
  the used space), and on macOS the outline view gives a captioned row its own height.
  `.context_menu(|id, menu, _, _| menu.item("Eject", Eject))` gives each row its own menu: a
  right click (or a control-click on macOS) asks for the menu with the row's id and leaves the
  selection alone, as the sidebars of Files, Explorer, Finder and Mail do.
  `.on_middle_click` reports a middle click on a row without selecting it.
- `sidebar`, `inspector`, `toolbar`: window structure, covered in [Patterns](../concepts/patterns.md).
- `tab_strip` and `tab_view`: in-window tabs over a stack of pages. Windows that are tabs are a
  window option. See [windows and tabs](../guides/windows-and-tabs.md).

## Feedback

- `toast_overlay` and `banner`: transient and persistent messages. AppKit has neither, so nd draws
  both on every OS. On macOS, you get a glass capsule, and VoiceOver announces each toast.
- `status_page`: an empty or error state with a symbol, title, and description. On macOS, it's
  SwiftUI's `ContentUnavailableView` when the app links Swift, and a native stack otherwise.
- `progress` and `spinner`: determinate and indeterminate progress. On macOS, they're the system
  indicators.
- `Alert`, `open_dialog`, and `save_dialog`: the system alert (a sheet on the window) and file
  pickers. See [Patterns](../concepts/patterns.md#alerts-sheets-and-pickers).

## Forms and controls

- `button`, `icon_button`, `button_group`: the system bezel on macOS, adjustable with
  [overrides](../concepts/overrides.md). Use `.tooltip("Grid View")` to name an icon button,
  including one in a toolbar. On Adwaita the tooltip appears after half a second, centered
  below the control or above it when there is too little space below. Long tips wrap at
  50 characters or the available width, with 6 px clear at the window edges. Source list
  actions also show their tooltips on hover.
  For a path bar, use `button("home", "Home").flat()`. It uses regular-weight text and adds
  10 px of layout padding on each side, including around AppKit’s native borderless
  button. Use `.borderless()` to keep the usual text weight and padding.
- `text_field`, `secure_field`, `search_field`, `text_area`, `combo_box`: the
  AppKit text classes on macOS. The native control owns the text while it has focus, so IME and
  undo work as expected. For an inline rename in a list cell, give the field
  `.select_on_focus(0..stem_chars)`, focus it with `window.focus_id(cx, "rename")`, commit in
  `.on_end_editing` (Return, or focus leaving the field) and drop the field in `.on_cancel`
  (Escape, which ends the edit without `TextEditingEnded`). A press in the field stays the
  field's: the list under it doesn't select, activate, or take the keys. A `text_area` that is
  the whole page (a notes editor) takes `.borderless()`: no bezel, focus ring or fill.
- `emoji_picker("id").open(window, cx, |emoji, cx| ..)`: a popover at any element that hands
  back the emoji chosen, the system Character Viewer on macOS. See
  [overlays](../guides/overlays.md#emoji-picker).
- `switch`, `checkbox`, `radio_group`, `segmented`, `select`, `slider`, `stepper`: the AppKit
  control of the same name. `select` can map to a pop-up, a segmented control, or a radio group.
  `segmented(..).icons([..])` shows an icon per segment, and each option's title becomes that
  segment's accessible name and tooltip:
  `segmented("view", ["List", "Grid"]).icons([Icon::Menu, Icon::Image])`.
- `date_picker` and `color_well`: `NSDatePicker` and `NSColorWell` on macOS.
- `form`, `form_section`, `form_row`, `settings_group`, and `settings_form`: grouped rows. A form
  scrolls itself. `form().title("Forms")` sets a page title that scrolls away with the rows, and
  `.pin_title()` keeps the title above them, as Windows Settings does. For `settings_form`, see
  [settings and config](../guides/settings-and-config.md). On Linux the sections stay in a centred
  600 px column, and `.clamp(px(..))` sets that width on every system. `.fade_edges()` fades the
  rows into the page at an edge they scroll past, and a `source_list` has the same.
- `form_row(label).on_activate(..)`: the whole row is one button with a chevron, and
  `navigation_row` is the short form of it. `.value(..)` shows what the row is set to and moves under
  the label when there is no room beside it. `.leading(..)` holds a thumbnail or an icon.
  `.accessory(..)` holds a control beside the label, such as a menu button, which is pressed on its own.
- `expander_row(id, title)`: a header that opens and closes the rows added with `.child(..)`. The app
  keeps whether it is open: pass it to `.expanded(..)` and change it in `.on_expand(..)`.
- `form_field(label)`: a label over any control, with `.help(..)` or `.error(..)` under it. A screen
  reader reads that text, or the `.help(..)` of a `form_row`, as the description of the control. An
  error also marks the control invalid.

## Layout and windows

- `scaffold`, `titlebar`, `window_controls`, `glass`, `glass_group`: structure and materials, in
  [Patterns](../concepts/patterns.md).
- `split` and `split_pane`: an `NSSplitView` with the system divider. The app controls the ratio.
- `pane_tree`, `dock_view`, and `tiles_view`: split-pane models for editors and tiled layouts,
  drawn on every OS.
- Virtual lists, tables, grids, and trees for large data: see [virtualization](../guides/virtualization.md).

## Media and content

- `image`: an image with a decode pipeline that sizes to the display and caches the result. On
  macOS, it's layer contents.
- `image_view`: a picture shown whole, with zoom and pan by pinch, wheel, keyboard, and drag.
- `nd::preview`: any file in a pane or a preview window, from pictures and video to Markdown and
  PDF: see [file preview](../guides/preview.md).
- `player_bar`, `seek_bar`, and `lyrics_view`: transport controls, a seek bar with a buffered
  range, and synced lyrics. No platform has these, so nd paints them from the theme on every OS.
- `shelf`: a horizontal scroller. On macOS, it has the OS's momentum and rubber band.
- `composer`, `chat_bubble`, `chat_row`, `avatar`, and `avatar_group`: messaging parts, painted
  from the theme.

## Native or drawn

On macOS, controls that have an AppKit class use it. nd draws the content that you compose (`div`,
`text`, `canvas`, and components with no AppKit counterpart) with tokens resolved from the OS. On
Linux and Windows, nd draws everything through GPUI with that platform's preset. A drawn component
still follows [theming](../concepts/theming.md), so light and dark mode, the accent, and radii go
through the same code path. If you need a component that isn't here, define one with
[native widgets](../concepts/native-widgets.md).

Icons share one vocabulary: `Icon` from `nd-icons`, named after Lucide. macOS draws the matching
SF Symbol, and Windows draws the matching Segoe Fluent Icons glyph (the font that Windows 11's own
apps use). On Linux the Adwaita preset looks up the desktop's symbolic icon and tints it with
the current text color. For example, `Icon::Search` uses `edit-find-symbolic`, `Icon::Menu` uses
`open-menu-symbolic`, and `Icon::ArrowLeft` uses `go-previous-symbolic`. Missing symbols fall back
to the bundled Lucide shapes, which the web also uses. An app's registered icon keeps its own SVG.
To draw the Lucide shapes there too, start the app with `Application::symbolic_icons(false)`. That
also turns off the way icons such as play and pause change into each other.

Pass a freedesktop name including `-symbolic` and a fallback anywhere a widget takes an `Icon`.

```rust
let grid = Icon::symbolic("view-grid-symbolic", Icon::Image);
let toggle = icon_button("grid", grid).tooltip("Grid View");
```

On Linux the Adwaita preset looks in the current icon theme, inherited themes, Adwaita, then `hicolor`.
It fits the original SVG into the icon slot, tints it with the widget's foreground color and
follows changes to the desktop theme. If the symbol is missing, nd draws the fallback icon.
Other presets, macOS, Windows and the web always draw the fallback.

## Linux icon files

For full-color artwork, these Linux functions return an `Option<PathBuf>` you can pass to
`image(path)` or turn into an `ImageSource`. The last two arguments are the logical size in pixels
and the integer display scale. For a 32 px slot on a 2x display, use `32, 2`.

| Request | Example |
| --- | --- |
| Freedesktop name, without the file extension | `nd::icons::themed("folder-download", 32, 2)` |
| Known MIME type, such as a chat attachment | `nd::icons::for_mime("application/pdf", 32, 2)` |
| App, by the `Icon=` of its desktop file | `nd::icons::app_icon("org.gnome.Loupe", 16, 2)` |
| Path to a file or directory | `nd::icons::for_file(&path, 32, 2)` |

nd looks in the current theme, its inherited themes, Adwaita, `hicolor`, then the unthemed directories.
It returns the closest available SVG or PNG, or `None` if no candidate exists. A MIME lookup also
tries the generic file type. A named file keeps its original colors. Use
`icon(Icon::Folder, 16.)` for a foreground-tinted control.

Run path lookups on a worker thread. With GIO, `for_file` uses the local file URI from
GNOME Files' `metadata::custom-icon`, then `metadata::custom-icon-name`, then the desktop's
standard names. This picks up Home, Desktop and XDG folders such as Documents and Downloads,
even if the user moved or renamed them. Without GIO, nd checks for a directory and matches
file names against the shared MIME database. Use `for_mime` when you already know the type.

For overlays, `nd::icons::file_icon(&path, 32, 2)` returns an `Option<FileIcon>` with the same
`path` and a list of `emblems` from GVfs, including a symlink emblem for links. Resolve each
emblem with `themed` at its own size. For virtual locations, pass `user-trash` or
`user-trash-full`, `folder-remote`, `drive-harddisk` or `drive-removable-media` to `themed`
according to the state of the item. If you cache results, include `nd::icons::theme_name()`,
the path, size and scale in the key and refresh the entry when its metadata changes.

For PNG bytes on Linux or macOS, check `nd::platform::has(Feature::FileIcons)` and call
`Shell::file_icon(path, side)` off the UI thread. Here `side` is the output size in physical pixels.
