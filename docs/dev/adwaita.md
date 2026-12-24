# nd-adwaita: GNOME's look in one crate

`crates/nd-adwaita` draws GNOME's look with GPUI, in two dialects from one set of colours:
libadwaita's controls, for windows, and GNOME Shell's, for a desktop's own surfaces (`shell`).
`nd-backend-gpui` draws every nd app's Linux look with it, and the Dwerg desktop's shell draws its
own with it. The measures of each control are in [hig/linux.md](hig/linux.md).

The crate depends on `nd-gpui`, `nd-theme`, `nd-icons` and `nd-gesture`, and never on `nd`, `nd-ui`
or a backend. It draws and nothing else: the caller hands it a `Look` (the theme's colours and the
control sizes, `Look::of(theme).on_grid(grid)`), what the control shows and where the pointer is, and
adds the role, the clicks and the keys to the element it gets back. What it keeps between frames is
kept for the caller, in values the caller owns (`Fades`, `selection`).

`cargo run -p nd-adwaita --example gallery` shows every control in every state (`d` for dark, `s` for
the shell's, `p` for palettes that are hard to read).

## What stays in the shell

`shell` has what a bar, a menu and a panel are made of: bar buttons, workspace dots, menus and their
rows, the quick settings panel with its tiles, tile menus and round buttons, the notification banner,
the OSD and dash items. A control moves here when an app or a plugin could show it too. Everything with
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

## Colours

No control has a colour of its own: `Look`, `Shell` and `Button::fills` read the theme, so GNOME's
colours with an accent, a palette made from a wallpaper and a fixed theme all reach everything. The
colours that fall short of the ratios above are moved in lightness until they pass, never replaced
([tone.rs](../../crates/nd-adwaita/src/tone.rs), `nd_theme::color::legible`).

When the theme changes in an open window its colours fade to the new ones in 200 ms, without a layout,
and at once with reduced motion. In a Dwerg session the compositor fades the whole screen, so an app
there changes at once. Where the palette comes from is in
[theming](../content/concepts/theming.md#where-the-colors-come-from).

## Licences

libadwaita is LGPL and GNOME Shell is GPL. Nothing of their style sheets or code is copied: sizes and
colours are measured from what they draw.
