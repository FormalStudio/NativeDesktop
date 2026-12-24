# GNOME menus: GTK 4.24.2 with libadwaita 1.10.0 (left) next to nd (right)

The "before" column is read from the old code and goldens; no capture of the old build was made.

| | nd before | GTK | nd now |
| --- | --- | --- | --- |
| Popover radius | 9 | 15 | 15 |
| Shadow at 1.5, 5.5, 10.5 px outside (light) | `shadow_md` | 233, 244, 248 | 233, 244, 248 |
| Row height, inset, radius | 28, full width, square | 32, 6, 9 | 32, 6, 9 |
| Minimum width | 180 | 120 | 120 |
| Highlight, dark | square fill | 74,74,78 | 74,74,78 |
| Check mark at 2x | text glyph | x 278 to 301 | x 278 to 301 |
| Radio | none | 18 ring, 8 dot | 18 ring, 8 dot |
| Separator margin | 4 | 6 | 6 |
| Shift+Ctrl+V | Ctrl first | Shift first | Shift first |
| Disabled inline button | 50% | 30% | 30% |
| Inline buttons | 38, spread | 32, leading | 32, leading |
| Submenu | cascades on hover | page, on click | page, on click |
| Menu top edge | at the pointer | 1 px under it | 1 px under it |
| Pressed row, light and dark | not measured | 216,216,217 and 92,92,95 | 216,216,217 and 92,92,95 |
| Text ink (label coverage), light 1x, 2x | not measured | 0.083, 0.082 | 0.075, 0.078 |
| Text ink (label coverage), dark 1x, 2x | not measured | 0.083, 0.082 | 0.098, 0.090 |

The text ink rows are still open: glyph blending belongs to the text renderer shared by all of nd, not to the menus.

Captures, each menu as GTK draws it and then as nd does, in the same headless GNOME Shell:
[light 1x](gtk-left-nd-right-light-1x.png), [light 2x](gtk-left-nd-right-light-2x.png),
[dark 1x](gtk-left-nd-right-dark-1x.png), [dark 2x](gtk-left-nd-right-dark-2x.png). Trove's
[Open With](trove-open-with-light-1x-dark-2x.png) shows app icons, light at 1x and dark at 2x.
