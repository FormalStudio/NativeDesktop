+++
title = "Carousel"
description = "Page through a collection of pictures or cards on a horizontal shelf."
+++

# Carousel

Keep a `ShelfHandle` in the view for each carousel. Give the carousel a label and
a height in points. Each child fills one slot, so a picture can load after the
first layout without moving the next slide. Page dots sit below that height.

<!-- docs:snippet examples/gallery/src/media.rs#carousel -->

The default shows one slide at a time. `per_view(2)` shows two and `peek(0.12)`
reserves 12 percent of the viewport for a glimpse of the next slide. Each step
moves one slide. The last group lines up with the trailing edge. The peek is
capped at 45 percent of a full slot so the last two stops stay distinct.

Use `bleed(32.)` in a column with 32 points of horizontal padding. Slides
pass through the padding to the pane edges. The first and last slides still
rest against the column margins. The peek and step use the column width.

Swipe, drag, press a dot or use the arrows. Tab to the carousel to use Left,
Right, Home and End. With `looping(true)`, paging forward from the end returns
to the start. `auto_advance(Duration::from_secs(8))` waits at least five seconds
between steps and pauses during a drag, on hover, on focus or with reduced motion. Tab to a control
in another slide to bring that slide into view.

Read the zero-based index with `handle.current_page()`. Call
`handle.scroll_to_item(index)` or `handle.page(1)` and notify the view to
move it from another control.
