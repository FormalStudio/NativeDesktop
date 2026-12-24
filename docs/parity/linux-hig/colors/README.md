# GNOME colours: GTK 4 with libadwaita (left) next to nd (right)

Both windows ran in the same headless GNOME Shell 51 with the same gtk.css, at 1x in the dark style.
Colours were read at the same place in each window.

| Capture | gtk.css | What to compare |
| --- | --- | --- |
| [Regions](regions-dark-1x.png) | opaque colours for every region | sidebar, header, view, window, card and divider; focused on top, backdrop below |
| [Popover](popover-card-dark-1x.png) | the same | the popover, and on the left the card above it: both `#282726` |
| [Translucent](translucent-dark-1x.png) | `alpha()` sidebar, card and header colours | the blended sidebar, header and card |
| [Text](text-dark-1x.png) | a bright text colour per region | the close button takes the text colour of the inspector under it (white), not the window's green |

Every colour equals libadwaita's except these, which differ by one level in one or two channels
from rounding: the banner in the backdrop, and with translucent colours the sidebar, its header, the
divider in the backdrop and the sidebar banner.

The view rows in the last two captures take the window's text colour because the test app paints a
plain `div` with the view colour. The left window has no content header or view in the text capture.
