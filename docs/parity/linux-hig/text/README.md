# GNOME text: GTK 4.24.2 (top) and nd (bottom)

The same 46 labels in Adwaita Sans, in the same headless GNOME Shell 51.2, compared pixel by pixel
at the same place. Ink is the summed glyph coverage. A pixel diff is the summed difference as a
share of GTK's ink. Each cell holds the worst label of its row.

| scale | text | labels | ink diff | width diff, device px | baseline diff | pixel diff mean, worst |
| --- | --- | --- | --- | --- | --- | --- |
| 1x | plain, 12 to 24 px | 18 | +0.0% | 0 | 0 | 0.1%, 1.1% |
| 1x | accented Latin | 2 | +0.5% | 0 | 0 | 0.2%, 0.5% |
| 1x | Greek | 2 | +0.0% | 0 | 0 | 0.0%, 0.0% |
| 1x | Cyrillic | 2 | +0.2% | 0 | 0 | 0.1%, 0.2% |
| 1x | small, 8 to 11 px | 4 | +12.2% | 2 | 0 | 4.7%, 12.2% |
| 1x | kerning | 3 | +0.0% | 0 | 0 | 0.0%, 0.1% |
| 1x | large, 28 to 72 px | 4 | +0.5% | 0 | 0 | 0.1%, 0.5% |
| 1x | italic | 6 | +0.0% | 0 | 0 | 0.0%, 0.0% |
| 1x | Hebrew line | 2 | +0.0% | 1 | 0 | 12.1%, 12.6% |
| 1x | CJK | 2 | -0.6% | 2 | -2 | 117.2%, 134.3% |
| 1x | Arabic line | 1 | -0.1% | -10 | 0 | 80.1%, 80.1% |
| 1.25x | plain, 12 to 24 px | 18 | +1.8% | 0 | 0 | 0.5%, 1.8% |
| 1.25x | accented Latin | 2 | +0.0% | 0 | 0 | 0.0%, 0.0% |
| 1.25x | Greek | 2 | -0.0% | 0 | 0 | 0.9%, 1.9% |
| 1.25x | Cyrillic | 2 | +0.1% | 0 | 0 | 0.0%, 0.1% |
| 1.25x | small, 8 to 11 px | 4 | +0.7% | 0 | 0 | 0.3%, 0.7% |
| 1.25x | kerning | 3 | +4.8% | 0 | 0 | 2.1%, 4.8% |
| 1.25x | large, 28 to 72 px | 4 | +0.1% | 0 | 0 | 0.0%, 0.1% |
| 1.25x | italic | 6 | +1.6% | 0 | 0 | 0.7%, 1.6% |
| 1.25x | Hebrew line | 2 | +0.0% | 1 | 0 | 9.8%, 11.7% |
| 1.25x | CJK | 2 | -1.0% | 2 | -2 | 116.5%, 137.3% |
| 1.25x | Arabic line | 1 | +0.3% | -12 | 0 | 84.3%, 84.3% |
| 1.5x | plain, 12 to 24 px | 18 | +0.2% | 0 | 0 | 0.0%, 0.2% |
| 1.5x | accented Latin | 2 | +0.0% | 0 | 0 | 0.3%, 0.5% |
| 1.5x | Greek | 2 | +0.0% | 0 | 0 | 0.0%, 0.0% |
| 1.5x | Cyrillic | 2 | +0.1% | 0 | 0 | 0.0%, 0.1% |
| 1.5x | small, 8 to 11 px | 4 | +0.0% | 0 | 0 | 0.0%, 0.0% |
| 1.5x | kerning | 3 | +0.0% | 0 | 0 | 0.7%, 2.1% |
| 1.5x | large, 28 to 72 px | 4 | +0.5% | 0 | 0 | 0.1%, 0.5% |
| 1.5x | italic | 6 | +0.1% | 0 | 0 | 0.2%, 1.0% |
| 1.5x | Hebrew line | 2 | +0.0% | 0 | 0 | 10.2%, 10.9% |
| 1.5x | CJK | 2 | -0.3% | 4 | -3 | 120.3%, 138.2% |
| 1.5x | Arabic line | 1 | +0.0% | -14 | 0 | 82.3%, 82.3% |
| 2x | plain, 12 to 24 px | 18 | +0.0% | 0 | 0 | 0.0%, 0.5% |
| 2x | accented Latin | 2 | +0.0% | 0 | 0 | 0.0%, 0.0% |
| 2x | Greek | 2 | +0.0% | 0 | 0 | 0.0%, 0.0% |
| 2x | Cyrillic | 2 | +0.0% | 0 | 0 | 0.0%, 0.0% |
| 2x | small, 8 to 11 px | 4 | +0.0% | 0 | 0 | 0.0%, 0.0% |
| 2x | kerning | 3 | +0.0% | 0 | 0 | 0.7%, 1.3% |
| 2x | large, 28 to 72 px | 4 | +1.6% | 0 | 0 | 0.6%, 1.6% |
| 2x | italic | 6 | +0.0% | 0 | 0 | 0.1%, 0.4% |
| 2x | Hebrew line | 2 | +0.0% | 2 | 0 | 11.1%, 12.2% |
| 2x | CJK | 2 | -1.0% | 5 | -3 | 118.8%, 142.8% |
| 2x | Arabic line | 1 | +0.0% | -18 | 0 | 86.9%, 86.9% |

Dark gives the same rows to a tenth of a percent.

What is left:

- GTK cuts off the top pixel row of some hinted glyphs (8 px at 1x, 24 px at 1.25x), because it clips
  text to its unhinted extents. nd draws them whole. That is nearly all of the ink difference.
- Both place glyphs in quarter pixels. One that lies on the edge between two can take the other quarter,
  which gives the last percent at 14.7 and 9.3 px.
- Pango draws the space beside a Hebrew, Arabic or CJK word from the fallback face, nd from
  Adwaita Sans. GTK also makes a line taller for a CJK face and lowers its baseline. nd keeps the
  text style's line height. The glyphs are the same.
- nd snaps boxes to device pixels, so at 1.25x and 1.5x a label whose box starts between two pixels
  can sit one pixel from GTK's.

## Settings

`font-rendering=manual` with `font-hinting` slight, full and none, and `font-antialiasing=none` with
slight and no hinting, changed while nd runs: the 18 plain labels from 12 to 24 px are pixel for pixel
GTK's at 1x and 2x (0.0%). With `text-scaling-factor` 1.5 they differ by 1.1% at worst. Labels
of 32 px and up sit 1 to 2 px lower under `manual` when they take their line height from the window's
body text instead of a text style.

## Captures

[Light 1x](gtk-top-nd-bottom-light-1x.png), [light 2x](gtk-top-nd-bottom-light-2x.png),
[dark 1x](gtk-top-nd-bottom-dark-1x.png), [dark 2x](gtk-top-nd-bottom-dark-2x.png).
