# nd-adwaita: GNOME's look in one crate

`crates/nd-adwaita` draws GNOME's look with GPUI, in two dialects from one set of colours:
libadwaita's controls, for windows, and GNOME Shell's, for a desktop's own surfaces (`shell`).
`nd-backend-gpui` draws every nd app's Linux look with it, and the Dwerg desktop's shell draws its
own with it. The measures of each control are in [hig/linux.md](hig/linux.md).

The crate depends on `nd-gpui`, `nd-theme`, `nd-icons` and `nd-gesture`, and never on `nd`, `nd-ui`
or a backend. It draws and nothing else: the caller hands it a `Look` (the theme's colours and the
control sizes, `Look::of(theme).on_grid(grid)`), what the control shows and where the pointer is, and
adds the role, the clicks and the keys to the element it gets back. What it keeps between frames is
kept for the caller, in values the caller owns (`Fades`, `selection`). A control's own fade is for the
pointer, so when the theme changes the caller settles its `Fades` and the next frame has the new
colours everywhere.

On Linux the icons are the desktop's: each comes from the icon theme in GNOME's settings by its symbolic
name, and nd's own is drawn where the theme has none. There is nothing to set up. `nd_icons::theme_name()`
reads the setting ahead of the first frame, and `icon::use_symbolic(false)` turns the icon theme off for
the thread, as `nd-backend-gpui` does for a window in another platform's look. An app turns it off for
all its windows with `Application::symbolic_icons(false)`, and the icons that change into each other
with it.

`cargo run -p nd-adwaita --example gallery` shows every control in every state (`d` for dark, `s` for
the shell's, `p` for palettes that are hard to read). `m` there plays the icons that change into each
other, `t` at a tenth of the speed.

## What stays in the shell

`shell` has what a bar, a menu and a panel are made of: bar buttons, workspace dots, menus and their
rows, the quick settings panel with its tiles, tile menus and round buttons, the notification banner,
the OSD and dash items. A panel holds its content 18 px from its line, so 364 px of content make one of
402, and its shadow is 20% black in dark and 5% in light, as in GNOME Shell. A control moves here when an app or a plugin could show it too. Everything with
state, layout or a service behind it is Dwerg's `dwerg-ui`: the bar's layout, the clock and calendar,
the notification list, the overview and its window previews, search results, the lock screen.

## Rules every control keeps

`crates/nd-adwaita/tests/controls.rs` measures these at scale 1, 1.25, 1.5 and 2, and compares every
control in every state with its picture in `tests/goldens`:

- A ring is as thick on the diagonal as at the top, within 5%. It is a border, never a spread shadow.
- A translucent line has one strength: no pixel of it is painted twice.
- No pixel of a fill outside the outline it lies in.
- Equal space on both sides of what is centred (a knob, a dot, a mark).
- Hairlines on whole device pixels.
- Nothing moves between two states of a control.
- Text reads at 4.5:1 in every state, and what shows a state (an on switch, its knob, a check mark, a
  slider's filled part, the focus ring) at 3:1, in GNOME's colours and in three palettes that are hard
  to read: one near black, one pale yellow, one mid grey.

Two things are left as quiet as GNOME has them, under 3:1: the ring of an unticked box and the trough
of a switch that is off. The label beside them and the knob's place carry the state.

## What GTK and St draw badly

Measured on GTK 4.24 with libadwaita 1.10 and on GNOME Shell 51.2, both headless.

| Defect | There | Here |
| --- | --- | --- |
| Outlines at scale 1.25 | GTK draws a 2 px outline 2.5 device pixels wide, one row of it soft ([picture](../parity/linux-hig/controls/defect-soft-outline.png)) | 2 whole pixels, crisp on every side |
| St: an `inset` shadow used as a ring | Even without a border on the widget. With a border the inner radius is wrong: 1.15, 1.26 and 1.45 times as thick at its thickest as at its thinnest with a border of 1, 2 and 4 px, up to 1.8 times the width asked for ([picture](../parity/linux-hig/controls/defect-st-rings.png)) | A border on its own box, within 5% |
| St: a spread shadow used as a ring | Jagged, 1.27 times as thick at its thickest at scale 1 and 1.10 at scale 2 (same picture) | The same border |
| St: an `inset` shadow on a widget with no background | Not drawn at all | Rings do not need a fill |
| St: a button's label | 1 px too high: 15 device pixels over its capitals and 19 under them at scale 2 | Centred by its capitals, within one device pixel |
| Contrast in GNOME's own colours | White on a hovered suggested button 3.8:1, a pressed destructive label 3.0:1, a placeholder 4.3:1, the focus ring in light 2.1:1 ([picture](../parity/linux-hig/controls/contrast.png)) | 4.5:1 for text and 3:1 for the ring |

GPUI had three of its own. A shadow with a spread kept its box's corner radius, so its corners were
too tight (fixed in patch 0060). It paints a hollow outline in strips, and at corners that end half way
through a device pixel two strips paint the same row on Linux; the crate rounds its radii to whole
device pixels. An opacity on an element goes to each of its parts, so a disabled switch showed its
trough through its knob; `Look::faint` mixes the colours instead.

Side by side, GTK left and nd right: [light at 1.25](../parity/linux-hig/controls/gtk-left-nd-right-light-125.png),
[light at 2](../parity/linux-hig/controls/gtk-left-nd-right-light-200.png),
[dark at 1.25](../parity/linux-hig/controls/gtk-left-nd-right-dark-125.png),
[dark at 2](../parity/linux-hig/controls/gtk-left-nd-right-dark-200.png).

What changed in an app when its drawing moved here is in the changelog, before on the left and after on
the right in [this picture](../parity/linux-hig/controls/changes.png).

## Motion

**Icons.** `morph` draws an icon that goes over into the next one drawn under the same id when the two
are states of one thing, and changes at once when they are not. `STATES` in
[morph.rs](../../crates/nd-adwaita/src/morph.rs) is the list: play and pause, menu and close, add and
close, the arrows and chevrons, volume and Wi-Fi levels, muted, Wi-Fi off, microphone, notifications,
password, favorite, light and dark, copy and done, a download with its progress, lock, full screen, and
a sidebar shown or hidden. All of them, a frame of a 60 Hz screen each:
[enlarged](../parity/linux-hig/controls/morphs.png), [at 16 px](../parity/linux-hig/controls/morphs-16.png)
at scale 1 (left) and 2.

- Each pair is drawn from the parts the two icons share. A part goes to its new place as itself; only
  what is new appears, from where it belongs.
- At rest it is the icon theme's own icon. The parts are compared with it once, and an icon theme that
  draws the pair another way gets no morph. So do Lucide's and Segoe's icons on other looks.
- Adwaita has no empty heart, so a heart changes at once. It has one sidebar icon, so the hidden state
  (`Sign::Sidebar`) is our own and no app shows it unless it asks for it.
- A spring per axis, 0.24 s, critically damped: turned back half way it goes back from there, at the
  speed it had. No frame is asked for once it is at rest, and with reduced motion it changes at once.

nd uses it for the icon of a button and for `icon()`, on the Adwaita look.

**Selection.** `selection` is nd's one moving highlight, under sidebars, lists, trees, tabs, view
switchers, segmented controls, toolbar tabs and the date picker. `Shell::highlight` is the shape for a
menu's rows and the dash; `Shell::dots` takes a position between two workspaces, so it follows a swipe.
The menus of nd's apps keep GNOME's highlight, which does not move: a pointer crosses their rows too
often. It keeps the spring of 0.13 s it had, and `selected` in the crate's tests has the cases it has to
survive: rows of any height, separators, rows added, sorted, grown or filtered out, a held key, right to
left, a page that opens, reduced motion.

## Where this goes beyond the HIG

The spacing, control sizes, header bars, boxed lists, keys and capitalization are those of
[GNOME's HIG](https://developer.gnome.org/hig/), and [hig/linux.md](hig/linux.md) has them per control.
These are our own, on purpose:

- The highlight of a selection moves to the next item. GNOME's changes at once.
- Icons that are states of one thing go over into each other. GNOME swaps them.
- The label and icon of a toggle that is on take the accent, beside the darker fill GNOME has.
- The focus ring is strong enough for 3:1 on any ground. GNOME's is 2.1:1 on its light buttons.
- A suggested button darkens under the pointer, so its white label keeps 4.5:1. GNOME's lightens.
- Colors can come from a wallpaper, on any control. GNOME apps take one of nine accents.

## Colours

No control has a colour of its own: `Look`, `Shell` and `Button::fills` read the theme, so GNOME's
colours with an accent, a palette made from a wallpaper and a fixed theme all reach everything. The
colours that fall short of the ratios above are moved in lightness until they pass, never replaced
([tone.rs](../../crates/nd-adwaita/src/tone.rs), `nd_theme::color::legible`).

When the theme changes, an open window is in the new colours in its next frame. A fade is the desktop's:
GNOME Shell and Dwerg's compositor lay the old picture over the whole screen and fade that. Where the
palette comes from is in
[theming](../content/concepts/theming.md#where-the-colors-come-from).

## Licences

libadwaita is LGPL and GNOME Shell is GPL. Nothing of their style sheets or code is copied: sizes and
colours are measured from what they draw.
