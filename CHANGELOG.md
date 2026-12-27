# Changelog

Releases are git tags on this repository. `nd upgrade` prints the entries between an app's tag
and the one it moves to.

## Unreleased

- A text area takes pasted files with `on_paste_files`: one `FilesPasted` for each paste, and no path
  in the text. A Return behind the paste submits once the files are there. A copy whose files cannot
  all be read comes as `Err(FilesUnread)`, never as a shorter list, and the text then stays unsent. On
  Linux copied files were a text of their names until now, or nothing. A field without `on_paste_files`
  asks for no files, and neither do a terminal and the command palette: on Windows it pasted their paths, and on macOS one that `accepts_media` gave them as
  `FilesDropped`, which now comes only from a drop.
- `Window::submit_id` and `App::submit_id` submit the text field that has the id now, as Return in it
  does, behind the pastes it waits for and the text that is still composed. They return `false` when
  there is no such field. Every other request, and every Return, ends in one `TextSubmitted` or one
  `NotSubmitted` (`on_not_submitted`), which says why: the app changed the text or the `draft` it belongs
  to, the field is disabled or gone, or the files could not be read. What was typed or pasted before the
  field was disabled is in it all the same. A custom backend has to implement
  `Backend::submit`, which returns whether the node takes a submit.
- `TextSubmitted` has the text as it was when the user sent it, which no later answer of the app's
  changes, the field's `draft`, and the pastes that the app's text does not say it has yet. Its `edit`
  is the last edit in it, and `FieldText::submit` answers the edits up to there, or refuses when the app
  has a later one. `TextChanged`, `TextSubmitted`, `FilesPasted` and `ImagesPasted` have new fields;
  make them with `::new`.
- `composer` stages pasted files as well and has the new events `Pasted`, `FilesUnread` and `NotSent`.
  `ComposerEvent::Send` comes from Return and the button alike, with the `Message` as the user sent it.
  `Draft::apply` returns `Option<Result<Outgoing, Unsent>>`: `Err` for a message that does not go, such
  as one whose draft or attachments changed since. `Draft::text` is a `FieldText`, and
  `Draft::attachments` an `Attachments`, which reads as a slice.
- `composer` shows two and a half rows of attachments and scrolls the rest, so its field and send button
  stay in the window however many there are. `ATTACHMENTS_HEIGHT` is that height.
- `nd::clipboard::read` gives the text, the picture and the files of one copy, or an error when it
  could not read all of them.
- Text fields, text areas and combo boxes lose no letter when keys come faster than the app answers. An
  answer to an older edit used to replace what was typed after it. Now an answer that changes the text
  counts only while the field is still at the edit it answers, and the app's answer to the last edit
  settles the text. An app that answers late or refuses edits keeps its text as the new `FieldText`. Its
  `set` writes a text of the app's own, which always replaces what the field has, and its `submit` (also
  on `TextFieldState`) takes a submitted text away and leaves what was typed after the submit. An edit or
  a submit counts only for the `FieldText` the field showed when the user made it, so one that is late
  never changes a draft the app has switched to. Undo does not bring back a message that was taken. A
  plain string still works, and answers every edit the app was given before it rendered. A field's
  `.text()` takes a `ControlledText`, which strings and `FieldText` are.
- When the app replaces the text of a field, a caret at the end of the old text goes to the end of the new
  one, also with a plain string. nd's own fields used to keep the caret's byte offset.
- On macOS, Undo after the app replaced the text of a field no longer throws.
- What is composed with an input method while the app writes its own text goes behind that text.
- On Wayland, nd's own text fields, text areas and combo boxes delete what an input method takes back
  (`delete_surrounding_text`): Backspace in Dwerg's emoji picker, or a word that an input method
  replaces, as one step to undo. Web pages and terminals ignore it. What a dead key shows stays when
  the compositor answers a commit.
- Undoing text that an input method composed puts the caret back inside the text.
- What an input method sends after the focus moved to another field no longer ends up in that field.
- Text that an input method is composing stays when the field or its window loses the focus, also in
  text areas and combo boxes, and its caret stands where the input method has it.
- Undo and redo in text fields bring back what was selected and in which direction, and undo a
  completion of a combo box as one step. What a user selects in one is no longer taken for its
  suggestion.

- `System::activities()` shows work that goes on, such as a copy or a timer, outside the app's
  windows. On Linux it uses Dwerg's live activities, Plasma's jobs, or the dock's progress bar with
  a notification at the end. Other systems answer `Unsupported` (`docs/content/guides/live-activities.md`).
- `nd::system::set_font_smoothing` draws letters on Linux a little darker, with the method of
  Clearstem: `Natural` for most screens, `Oled` for bright text on black. `Standard` stays the
  default and draws as before. The environment variable `CLEARSTEM_MODE` sets it for a whole session.
- `WindowOptions::private()` and `App::set_window_private` keep a window out of screen shares and
  recordings on Windows, and answer `CapturePrivacy::Unsupported` elsewhere. `private = true` under
  `[app]` does it for a whole app on Dwerg.
- `nd::preview`, behind the `preview` feature, shows a file in a window, a pane or over a window's
  content: pictures with zoom and pan, video and audio with their controls, PDF, Markdown, source,
  tables, archives and fonts. See the File preview guide and `examples/preview`.
- `quick_look` works on Linux: files open in the desktop's viewer (`org.dwerg.FilePreview1`), or in
  `nd::preview` in the app where there is none. `on_quick_look` hears which file the user went to and
  when the preview closed. It reports nothing on macOS yet.
- `Div::drag_out_files` lets any element carry files out of the window, and `nd::preview` uses it.
  What takes them copies them, unless the element has `.gives_file_moves()`.
  `WindowOptions::activated_by` opens a window with an activation token from another program, and
  `App::on_window_closed` runs once a window is gone, while its `Subscription` is kept.
- On Linux, notifications, live activities, print and file dialogs, a web page's file choosers, and
  dropped files take a D-Bus answer only from the program the app asked. Another program on the
  session bus could answer in its place: click a notification, confirm a print dialog, or say which
  files were chosen or dropped.
- On Linux, `window.open_dialog` and `window.save_dialog` open over their window, and
  `OpenOptions::parent` and `SaveOptions::parent` do it for `dialogs()`. Where neither the portal nor
  zenity can show a dialog, `dialogs()` answers an error instead of a cancel.
- Files from strangers can't take an app down through its pictures or `nd::preview`. Every picture,
  PDF, font, archive, song tag and text is read in a helper process with a memory limit, a deadline
  and a sandbox: it opens no file, reaches no network and starts no program. The helper is the
  app's own executable, run again, and `Application::new` takes over in it. Make the `Application`
  first in `main`, before a tokio runtime or any other thread: what runs earlier runs in the helper
  as well and can end it.
- A picture that fails to load is tried again while it is on screen, after a second and then less and
  less often. One whose server did not answer is also tried again when it comes back on screen,
  and every place that shows a picture shows it once one of them has loaded it. One whose helper is
  lost is read by another at once. `RETRY_AFTER` is gone.
- `PipelineConfig::fetch` now takes `(&str, &Wanted)` and returns `Result<Vec<u8>, FetchError>`, so a
  custom `fetch` of an earlier version no longer compiles. Return `FetchError::NoAnswer` when no server
  answered, which is tried again when the picture comes back on screen, and `FetchError::Refused` for
  the rest. `Wanted` says whether anyone still waits for the picture, for a long download to stop.
- A picture's download gives up on a server that is silent for 20 seconds. Outside the web it also stops
  when its picture is no longer wanted, takes at most three connections to one host, and no longer holds
  up pictures from files and memory. A host that does not answer holds up the others only while 32
  downloads wait at once.
- nd now needs `ureq` from 3.5.2 up to, not including, 3.7. An app with `nd-cef` and a lock file of its
  own needs `download-cef` 3.0.1 with it (`cargo update -p download-cef`), or the build fails wherever
  CEF is not on disk yet.
- A local video or song plays on Linux only with GStreamer's plugins for common formats, up to 8192
  by 4352 pixels. Game music, MIDI, Theora, ProRes, WMV and the like no longer play from a file; a
  URL still takes any plugin. Subtitles inside a local file are not drawn, and a file with more than
  64 tracks or 4 video tracks is refused. Playback runs in the app's own process and is not
  sandboxed.
- `nd::preview::poster` takes one picture of a local video, scaled and upright, without a player on
  screen. The helper decodes it in its sandbox. Linux only so far.
- Voice messages play on Linux: AMR, and CAF with Opus, AAC or uncompressed sound in it.
- A click on a segmented control or selector bar no longer shows the keyboard's focus ring.
- The cells of an inset table line up with their headers in the Fluent and macOS looks.
- Local video and audio plays only from a real recording, and never makes the player open a
  network connection.
- `image_view(source)` shows a picture whole and zooms it about the pointer, with pinch, Ctrl and the
  wheel, a double click, and pan.
- Pictures: animated PNG, BMP, ICO, TIFF, QOI, PNM, HDR, DDS and the JPEG inside a RAW file decode,
  color profiles are converted to sRGB, and AVIF and JPEG XL go through the system's decoder
  (`libheif` and `libjxl` on Linux).
  `ImageSource::drawn` draws a picture at the size it is shown, and `ImageSource::turned` turns one.
- `video(..).volume(v)`, `Div::on_pointer_move`, `App::defer`, `App::bounds_of` and the icons
  `Maximize`, `Minimize` and `RotateCcw`.
- A `label` with styled runs keeps its own `text_size` on the GPUI backend.
- The Linux look is drawn by a crate of its own, `nd-adwaita`, which the Dwerg desktop uses too
  (`docs/dev/adwaita.md`). What changes in an app:
  - At scale 1.25 and 1.5 rings, outlines and knobs are even and hairlines are whole pixels.
  - The focus ring takes the accent as it reads on its ground, at 3:1. Buttons, toggles and entries
    have it inside their edge, as libadwaita 1.10 does.
  - A suggested button gets darker under the pointer instead of lighter, and the labels of destructive
    buttons and placeholders are a shade stronger, so all of them read at 4.5:1 in every state.
  - Settings groups have libadwaita's soft shadow instead of a line, and the shadows of popovers,
    dialogs and toasts are GNOME's.
  - A flat toggle button that is on has 10% of the text color behind it, as in GNOME, not 16%.
  - The radio dot is 8 px, the mark of a mixed checkbox a round 12x4 bar, and a slider's knob 20 px.
  - A disabled switch or checkbox no longer shows its track through its knob or mark, and a short
    progress bar no longer sticks out of its trough.
- On the Adwaita look the icon of a button and an `icon()` go over into their other state: play into
  pause, a volume into the next, copy into done. Only two states of one thing do, and with reduced
  motion they change at once (`docs/dev/adwaita.md` has the list).
  `Application::symbolic_icons(false)` turns this and the desktop's icons off.
- On the Fluent look the count on a dragged stack of items is black on the light accent of the dark
  scheme, not white. On the look GPUI draws for macOS and the web a slider's knob is centred on its
  trough, not 1 px up and to the left of it.
- In a Dwerg session apps take their colors from the desktop's own palette file, live.
- New theme tokens: `surface.osd`, `text.on_osd` and `shadow`, with the `theme.toml` keys
  `surface.osd`, `text.on_osd` and `shadow.base`.
- A box shadow with a spread grows its corners by it, as CSS has it.
- Text on Linux is drawn as GTK 4 draws it: the same weight on dark and light, the same grid
  fitting and baseline, and narrower Adwaita Sans above 14 pt. Symbolic icons lose the same
  correction, so they are lighter on dark too.
  GNOME's font rendering, hinting, antialiasing and text scaling settings are followed live.
  The system's FreeType draws it, loaded at run time: apps need `libfreetype.so.6` 2.14 or newer
  for this. Without it they log a warning and draw the same shapes, no row of a glyph more than 7
  of 255 gray levels off at its darkest, except that the dot of an `i` or `j` touches the stem at
  some sizes (12, 13 and 18 px in Adwaita Sans) and `font-hinting` `full` looks like `slight`.
- A fallback font takes the weight of the text around it, on Linux and the web, whether the app
  lists it or the system picks it. A variable one such as Noto Sans CJK drew at its thinnest before.
- On Linux a label at its font's own line height grows for a taller fallback font, as in GTK, so a
  label with Chinese or Japanese in it is a few pixels taller. A line height the app sets holds.

- On GPUI backends a split's drag handle, the window controls' row and a scroll view's range follow
  a layout change right away. Before, they waited for the next redraw. With the `fast` feature a
  text field also ends its edit when it loses focus, and a scroll bar stays wide while the wheel
  turns over it.
- With the `fast` feature `nd::audit` no longer fails the contrast of text over a dimmed background
  that is dark enough for it.

- On GNOME an nd app has the surface colors of a libadwaita app under the same theme. nd reads
  every named color that libadwaita honors from the user's `gtk.css` and the files it imports, in
  GTK's color syntax, and each region has a token: `surface.view`, `surface.sidebar_backdrop`,
  `surface.secondary_sidebar`, `surface.dialog` and more. Popovers and menus take the popover text
  color. `theme.on(Ground::Sidebar)` gives the text and line colors for one region.

- `scaffold().content_on_view_ground()` puts the content pane and its header bar on
  `surface.view`, as GNOME Files does. A list has the color of its pane.

- An idle app no longer wakes twice a second for each file read or dialog thread it ever started:
  nd holds the `blocking` crate at 1.6.2, because the threads of 1.7.0 never exit. An app that has
  1.7.0 in its `Cargo.lock` runs `cargo update -p blocking --precise 1.6.2` before `nd upgrade`.
  From this version on, `nd upgrade` moves such a crate itself.

- An app on Linux takes less memory per window: its windows share one glyph and image atlas and one
  set of pipelines, and a window allocates its path textures once it draws a path. Its buffer for what
  it draws starts at 64 KB, not 2 MB, and the app's first texture for colour images at 1 MB, not 4 MB.

- On Wayland a window hidden for 10 seconds gives its buffers back and draws again when it is
  visible. A window with `window.set_prewarmed(true)` keeps them, so it shows a picture at once: a new
  one if the compositor asked for frames meanwhile, otherwise the one from before.
  A window with a role of its own gives them back whenever it has drawn nothing for 10 seconds, and
  its compositor goes on showing the last picture.

- `nd_gpui::gpui_linux::surface_role` opens a GPUI window whose Wayland surface role is the app's
  own protocol object, for a shell with a protocol of its own. Its first picture has the scale of its
  output, also when the role's first configure is read before the scale.

- On Linux, Windows and the web the Menu key and Shift+F10 open the context menu of the focused
  element or list row, under it and with its first item highlighted.

- A drag keeps its button when the pointer crosses the resize edge nd draws around a window on
  GNOME. Mutter moves the pointer between the window's surfaces there, and nd took the button for
  released, so files dragged out of the window at a normal speed never reached the other app.

- A row dragged out of a list looks like the row, on sheets when there are several, and on Wayland
  it follows the pointer outside the window too. Before, a blank card stopped at the window's edge.

- Files dropped on a Wayland window land where they are let go. When the pointer came to rest before
  nd had read which files were dragged, they went to where the drag had entered the window. A
  drop let go before that read was over did nothing. It now waits for it, up to ten seconds from the
  release, and stays with the element or row it was let go on; `.on_drop_files` lets an app settle
  the destination at the release, and its `files.if_lost` runs when the files never came.

- `WindowOptions::takes_file_moves()` offers other Wayland apps to move their files as well as copy
  them. The drop's modifiers then hold Control when the user, or the other app, asked for a copy.
  `files.then` hands the app a `DropAnswer`: the other app hears that its files were moved, and can
  delete them, only once `answer.taken()` was called. A drop whose target is gone, or whose files
  come too late, is given back, and so is one that only `FileDrop` or a text area heard of.

- `.drop_action(|item| Some(DropAction::Move))` on a drop target, a list, a source list or a tab strip
  says what a drop there does whatever keys are held, as on a trash. With Control held over one, the
  pointer and the app the files came from said that they would be copied.

- `WindowOptions::takes_file_moves()` works on Windows and X11. Files dragged over a window there were
  always reported as copied, whatever the app did with them, and Control was not reported.

- `drop_destination` on an element or a list names where its drops go, such as a folder's path. A drop
  on an outlined target with a name no longer does nothing because the window was about to be drawn
  again, as long as the name stays the same. The handler gets it in `Dropped::destination` and must
  drop there rather than look the folder up. A target with a name, outlined or not, gets a drop only if
  the screen showed it at the pointer as the button went up, under that name. One that came there since,
  as its list scrolled or the folder above it went, gets none.

- A drop target that is `.invisible()`, or in something that is, takes no drop. The one under it does.

- After a list, a table or a grid was scrolled, a click, a middle click, a swipe or a pinch on a row could
  go to a row that had left the view, and do nothing. Only what the window drew last takes input. A
  press beside a scrolled list closes the light-dismiss cover it is on, and ends editing in a field that
  was scrolled out of the list.

- `Dropped::action` says whether the app that files come from agreed to a move or a copy, so a trash can
  leave files alone that may only be copied. Control pressed or let go right before the release now
  reaches the drop.

- Files dragged over a target on macOS whose `drop_action` is a move show a move, no longer a copy.

- A file's name in a notification can no longer put a link or an image in it on Linux. The body and the
  subtitle are escaped for servers that read them as markup, so an app that sent markup itself now
  shows its tags.

- On GPUI backends a drop goes to the row, tab or element outlined when the button goes up, also when
  the list scrolls or changes at that moment. A quick drop, let go before the outline shows, goes to
  what is under the pointer while nothing there moves or is about to change. Any other release where
  nothing was outlined drops nothing on a list, a source list or a tab strip, and is not passed to
  `on_file_drop`.

- On GPUI backends a drop reaches only what is on top at the pointer. Files let go on a popover, a
  dialog, an alert or a sidebar laid over the content went to the row or the drop target under it, and
  so did files let go where a row is scrolled out of view, below a list's edge. A toast hides the row
  under it in the same way, a list under a dialog no longer scrolls as a drag rests near its edge, and
  files let go on a row of an open menu no longer choose it. A drop target that the sidebar or the
  toast lies in still gets its drops there.

- An unoptimised build draws deep trees on a small stack: a component inside another takes about
  40 KB of it, where it took over 320 KB. 48 of them nested fit the 2 MB of a test's thread.

- The Windows scroll bar widens 0.4 seconds after the pointer reaches it. Before, it stayed thin when
  the bar had been used in the last two seconds.

- A drag held near the edge of a scroll view or a list scrolls it. This is in the GPUI backend, so
  Windows and macOS apps on it scroll too, not only Linux ones. A source list with the macOS look
  scrolls as well.

- `list(..).on_spring_load` opens the folder a drag rests on, on every platform; Trove uses it on
  Linux, macOS and Windows. As in Files, a drag at rest opens one folder: the next needs the pointer
  to move over eight points first, and a drop lands on the row that came under the pointer. The
  delay is half a second on Adwaita and starts over once the pointer has moved over eight points, so
  a slow drag across a folder opens nothing. Spring-loaded `div`s and source lists follow the same
  rule.

- A list with `.drop_on` takes no drop on a row the drag carries, and does not open it. A file
  manager's folder dropped on itself, or on another folder dragged with it, stays where it is.

- `div().outline_drops()` outlines a drop target while a drag would land on it, and
  `list(..).drops_into_list()` does so for a list as a whole. `refuses_drops` on both, and on source
  lists and tab strips, turns a drag away: no outline, no spring-loading, no drop.

- The outline under a drag at rest follows the rows that come and go there.

- A drag between two rows of a source list marks the slot there. In the gap the rows leave between
  them it marked the end of the list.

- `DragItem::left_out` counts what another app dragged along that nd could not take. The other app is
  then never told that its files were moved, so it cannot delete one that stayed behind.

- On macOS files dragged in from other apps reach drop targets, as on the GPUI backend, and
  `FileDrop` only where none takes them.

- Of drop targets that fill one another the innermost takes the drop. Files dropped where a target
  refuses them no longer reach `FileDrop`.

- What a list shows while it is empty (`.empty(..)`) takes the drops the list does.

- `trash:///` and other URLs that are no local files are left out of a drop. nd took their path for
  one on the disk. So are a `file:` URL with an unescaped `#` or `?`, which was cut there, and a
  name that is not UTF-8, which could have named another file.

- Files dragged to another app on Wayland are also offered as text (their paths) and through the
  document portal, which Flatpak apps need. Files dragged in from a sandboxed app come through the
  portal when their own paths do not exist outside it.

- On Adwaita the header bars slide with their panes. The sidebar toggle stays where it is, the
  buttons beside it move to their new place, and the content's header always ends at the window's
  edge. A window with an inspector but no sidebar now has a header bar for each pane.

- `toolbar().sidebar_end(item)` ends the sidebar's header and moves to the end of the toolbar when
  the sidebar shuts. Use it for a main menu instead of moving the item yourself.

- On Adwaita under Linux the whole header bar moves the window, as in GTK: a press on a button,
  a window control or a custom item that travels past the desktop's drag threshold starts a window
  move and never clicks. Text fields, sliders, tabs and `.draggable()` items keep their own drags.
  A double, middle or right click on the bar does what GNOME's `action-*-click-titlebar` settings
  say. View switchers switch on the release, so a drag from one leaves the view alone.

- On Wayland a window stays drawn as active while the compositor moves it or shows the
  overview: it follows the toplevel's `activated` state, no longer the keyboard focus.

- `WindowKind::Floating { parent }` opens a window that stays above its parent, such as a file
  preview. It opens centered over the parent and closes with it.

- `cx.set_window_size(id, size)` changes the content size of an open window. `WindowCommand` has a
  `Resize(Size)` for it and no longer implements `Eq` or `Hash`.

- `cx.set_window_title` reaches the OS window on GPUI backends. Before, only grouped windows
  changed their title in the taskbar and the window switcher.

- `cx.close_window` and `cx.dispatch_action` can be called inside an entity's update. They run
  in call order when the update ends. Before, an observer or listener that used the same entity
  panicked.

- An action dispatched by another action's listener runs after that listener, in order. Before,
  one dispatched from a key press did nothing. `focus_id` in a listener keeps its place among them.
  More than 100,000 actions that each dispatch the next, in one go, are a loop and panic.

- `cx.scroll_into_view` takes effect in the window's next frame and finds elements that the same
  update adds. It returns nothing now, where it returned a `bool`. Remove any check of its result.

- Context menus can hold a row of small icon or emoji buttons: `menu.buttons("Add Reaction",
  [MenuButton::emoji("Heart", "❤️", React)])`. Left and Right move along it, Enter runs a button,
  and `.selected(true)` fills one. On macOS the row is a submenu. This adds a `Buttons` variant to
  `MenuItem`: an exhaustive `match` needs an arm for it, and code that rewrites the actions of menu
  items must also rewrite the ones in its `buttons`.

- Context menus on Adwaita look and behave as GTK's: 32 px rows on the popover's 15 px corners, the
  highlight shared by pointer and keyboard, GTK's shortcut labels, and radio marks. A submenu is a
  page that slides in under a back row. It opens by a click, Enter or Right, not by hovering. Esc
  closes the whole menu, and Space changes a toggle without closing it. A menu taller than the
  window scrolls. Button rows are 32 px buttons from the leading edge. Fluent and macOS menus are
  unchanged.

- Menu items can carry artwork in its own colours: `.app_icon("org.gnome.Loupe")` takes the `Icon=`
  of a desktop file (theme name, Flatpak export or path), `.image(MenuImage::Themed(..))` a name in
  the icon theme, and `.image(ImageSource::path(..))` any picture. `MenuItem::heading("Sort")`
  titles the items under it and `.radio(on)` makes an item one choice of several. An exhaustive
  `match` on `MenuItem` needs a `Heading` arm, and code that builds `MenuItem::Action { .. }` itself
  needs the new `radio` and `image` fields. `nd_icons::app_icon` resolves the same names.

- `Alert::confirm`, `window.confirm(..)` and any alert whose only other button is destructive now have
  Cancel as the button Return presses, on every platform. Before, Return ran the destructive action.
  `.default_button(index)` chooses the button, and is the only way to give Return to a destructive
  one. `Alert` has a `default` field for it, and `alert.default_index()` tells which one it is, or
  `None` when every button is destructive. On Adwaita, a Cancel that Return presses is no longer drawn
  as a suggested button.

- `AlertResponse` is an enum: `Button(index)` for the button the user pressed, or `Dismissed` when the
  alert ended without a press, because its window closed or the app has no chrome to show it with. Before,
  those answered with a button, on macOS and without chrome with the first one, which `Alert::confirm`
  takes for yes. Replace `response.0` with `response.button()`, an `Option`, or compare with
  `AlertResponse::Button(0)`.

- Escape in an alert without a Cancel presses the only button that is not destructive, such as a single
  OK, on every platform. When there is no such button or more than one, as with Save and Don't Save, it
  does nothing. Before, it pressed the last button. For that, `alert.cancel_index()` returns an `Option`.

- In drawn alerts, menus, the emoji picker and the command palette, a key that repeats because it is
  held down chooses nothing. Enter held on a menu item no longer confirms the alert the item opens,
  and Return held after it closed a menu or the picker no longer sends the draft in the field under it.
  GPUI's `KeystrokeEvent` has `is_held`, and X11 reports held keys, also through an input method and
  for a key that was already down when the window got the focus.

- `window.dismiss_menus(cx)`, or `nd::chrome::dismiss_menus(cx, window_id)`, closes the context menu
  and the emoji picker open in a window. A drawn menu from `.context_menu(..)`, and a picker opened in
  its place, close by themselves when their element leaves the window. So do the menus of source list
  rows, also when their parent collapses, and of tabs. `ContextMenu` has a `tied` field for that, an
  `Option<MenuTie>` that says whether the menu belongs to the whole element or to one row or tab of it.
  Code that builds a `ContextMenu` without `..Default::default()` needs the field.

- Return held down in a text field, text area or composer submits once. The exception is an on-screen
  keyboard on the web: browsers don't say that its Return key is held, so each repeat submits.

- On the web, alerts and the about panel are the ones Linux and Windows draw. Return and Escape work
  in them.

- `emoji_picker(..).selected(emoji)` marks the emoji the app has now and opens the picker on it.
  Choosing it again reports the same text, so an app can take it off. `.recents(list)`
  shows the app's own recent emoji in place of the list nd's apps share. `ChromeServices::emoji_picker`
  takes the whole `EmojiPicker`, whose fields are public, and the trait has `dismiss_menus`.

- On macOS, closing the Character Viewer ends the wait for an emoji: the callback gets `None` and the
  focus goes back.

- In the semantic tree, the items of an open drawn menu have their bounds in the window, so a test can
  click one by name.

- `emoji_picker_at_menu()` opens the picker when its menu item is chosen with the keyboard while a
  field has the focus. Before, it answered `None`.

- Drawn context menus take Home, End, Tab and Shift+Tab. Those keys, Page Up, Page Down, Insert,
  Delete and Backspace, alone or with Shift, no longer reach the app under an open menu.

- `checked` in `MenuItem::Action` is an `Option<bool>`, `None` for an item that is no toggle.
  `.checked(false)` now announces a toggle that is off. `MenuRow::Item` changed the same way, and
  `MenuButton::selected` is an `Option<bool>` too.

- `emoji_picker("id").open(window, cx, |emoji, cx| ..)` opens the emoji picker at any element, and
  `emoji_picker_at_menu()` in place of a context menu whose item was chosen. The skin tones can
  now be reached with the keyboard, with Up from the top row of the grid. On macOS it is the
  Character Viewer.

- `RowActions::swipe_to_act(distance)` runs a list row's action from the swipe itself: the action
  arms at the distance, runs when the fingers lift there, and the row springs back.

- `SwipePageEvent` has `travel`, in points, and `end`, which tells a swipe released too early
  (`SwipeEnd::FellShort`) from a cancelled one (`SwipeEnd::Cancelled`). On macOS both are
  `Cancelled`. Code that builds a `SwipePageEvent`, `RowSwipeEvent` or `RowSwipeConfig` itself
  needs the new fields.

- A plain element's `.role(..)` and its `Semantics` (checked, selected, expanded, enabled, value)
  reach the platform's accessibility API on the GPUI backend, with nd's keyboard focus. Menus and
  the emoji picker announce their items and the one the keyboard is on.

- On X11 with xf86-input-synaptics, which never reports the fingers lifting, a swipe on a list row
  ends when the motion does, so its actions open or run. After a pause has run an action, no row or
  page in the window takes a swipe until the pointer has moved. With libinput, a swipe can rest without being lost.

- On GPUI backends nothing is hovered once the pointer has left the window. Before, a redraw hovered
  the item it was over last again.

- On the GPUI backend on macOS and Windows, a row swipe whose lift never arrives, since it began over
  another window, springs back after a pause. Before, the pause ran the row's action.

- On macOS, a row swipe that the system cancels no longer runs the row's full swipe action.
  A row can be swiped while another springs back.

- Adwaita lists, tables, grids and scroll views show an overlay scrollbar during scrolling
  and pointer movement. Hover over the indicator to widen it and drag the thumb. Wheel and
  touchpad scrolling work over the bar. Click the track to move the thumb to the pointer or
  Shift-click to page. The thumb stays visible throughout a drag. Strips under 58 px across
  the scroll axis hide the bar.
  Use `.scrollbar_policy(ScrollbarPolicy::External)` on a scroll view to hide both bars.

- On Adwaita the toolbar search button announces its name and toggle state to assistive technology.

- On Adwaita, `.inset()` lists and tables in the content pane give rows a 24 px side margin
  and align padded cells with their column titles. Remove any matching padding your cells
  already add to avoid double indentation. Columns totalling the full view width now overflow
  by 48 px. Subtract twice `theme.spacing.list_gutter` when sizing them. Use `.narrow_inset()`
  in narrow panes for a 6 px gutter on each side. The gutters accept empty-space presses and
  the keyboard focus and drop outlines follow the rounded fill.

- On Adwaita and Fluent, pressing a button or scrolling cancels a pending tooltip.
  Leaving the window or switching to another window also dismisses visible and pending tooltips.

- `button("home", "Home").flat()` makes a compact, regular-weight text button for path bars.

- On Adwaita, buttons, toolbar items, source list actions and tab strips show their tooltips
  on hover. The sidebar toggle and icon segments use the same tooltip style. Long tips wrap
  and stay at least 6 px from the window edges.

- On Adwaita, selected grid items have rounded corners like `GtkGridView`. Full-width list
  and table selections stay square.

- On the Fluent preset, tabs of a `TabStyle::Strip` that don't fit scroll with the wheel or the
  two scroll buttons beside them, and a tab selected out of sight scrolls into view. Before,
  they could not be reached.

- Ctrl+Tab and Ctrl+Shift+Tab cycle the tabs of the `TabStyle::Strip` the focus is in, on every
  GPUI look but the macOS one. Your own bindings, grouped window tabs and a focused view that
  takes the key, such as a terminal, come first.

- Ctrl+Shift+Page Up and Ctrl+Shift+Page Down no longer switch between grouped window tabs on
  GPUI backends. GNOME's tab views move the tab with them.

- With an Icon Composer bundle in `app.icon`, Windows builds and Linux and Windows packages use
  the PNG of the same name beside it.

- `Icon::symbolic("view-grid-symbolic", Icon::Image)` works anywhere an `Icon` does.
  On Linux the Adwaita preset fits and tints the desktop theme's SVG. Other platforms and
  presets use the fallback icon, as does a theme missing the symbol.

- On Adwaita, `TabStyle::Strip` uses separate rounded fills for selected and hovered tabs,
  like window tabs. The selection slides between tabs.

- Adwaita column headers use dimmed bold captions with no permanent line underneath.
  The header is now 30 px tall, so rows start 6 px lower.

- `list`, `table`, `tree` and `grid` take `.selected(key)` or `.selected_opt(key)` for a single
  selection the app controls. On GPUI the highlight slides between rows and follows a row
  that moves. Tabs, window tabs, toolbar tabs, view switchers, segmented controls, calendar days,
  emoji categories and command palette results use the source tree's selection spring.
  Reduced motion skips the slide.

- On GNOME Wayland, windows now have rounded corners, a shadow, a dark-style outline and
  resize handles. The controls use the app's close handler. A floating `Titlebar::Native`
  window without a title row gets a header bar above its requested content size. Shadows and
  dividing lines follow the display scale. Tiled and maximized windows have square corners
  and no shadow. Compositors that supply their own decorations keep drawing them.

- `settings_form::<T>().without_fields(["editor.wrap"])` leaves individual rows out of
  the generated form while the settings handle continues to manage their values.

- The GPUI command palette reports its search box at the bounds of the displayed field.
  Accessibility and automation see it while the palette is open.

- Resizing a window renders its root again when the viewport changes. A view reading
  `window.viewport_size()` now picks the right layout on the first resize.

- GPUI tables show a sort icon beside the column title. On Adwaita, keyboard focus gives
  inset content rows the accent selection while sidebar rows keep their neutral fill.

- The GPUI sidebar toggle and F9 report both directions even when the app feeds the
  change back to `.collapsed(..)`. Fluent keeps the collapsed icon rail except on
  edge-reveal sidebars, whose floating panels show full rows. In a narrow window,
  opening and closing the panel reports `SidebarRevealed` separately. The leading edge
  can still reveal a collapsed `edge_reveal()` sidebar. Widening the window
  restores a sidebar that folded automatically unless the app changed its preference
  while narrow. The GPUI button shows a tooltip.
  On GPUI and AppKit the semantic button reports its expanded state and accepts clicks.
  AppKit reports the system button's visibility even without a content frame.
  Adwaita keeps sidebar buttons in the shared header and drops the heading when the app
  collapses the sidebar or the window folds it.

- Escape closes an open Adwaita toolbar search bar even when an app shortcut handles the key.
  Handling Escape in an inline GPUI search field leaves its query and focus to the app.
  `App::dismiss_search(window)` clears the query and releases focus on GPUI and AppKit.
  Persistent toolbar searches keep their text and focus.

- On GPUI, `menu_button` opens below the button or flips above it near the bottom of
  the window. If neither side fits, it uses the side with more room.
  `App::node_with_id` now returns the frame GPUI laid out, so the anchor includes the
  button's height.

- On Linux, Adwaita controls draw the desktop's symbolic icons in the current foreground
  color, with the bundled shapes for missing icons. `nd::icons::themed`, `for_mime` and
  `for_file` find full-color artwork, including XDG folders and GNOME Files custom icons.
  `nd::icons::file_icon` also returns emblem names. `Shell::file_icon` returns PNG bytes on
  Linux too.

- Open Linux windows follow GNOME's fonts, text scale, accent, contrast, motion, middle-click
  paste and window button layout. The Adwaita palette reads GTK 4's named color overrides.

- On Linux with Adwaita, scroll views show GTK's edge glow when a touchpad scroll, touch drag,
  wheel turn or fling reaches the end. The content stays in place. With reduced motion, the
  glow clears as soon as you lift your fingers.

- On Linux, two fingers scroll lists with momentum, reveal row actions and swipe through
  history with `.on_navigate` or `.on_swipe_page`. Pinch and rotation reach `.on_pinch` and
  `.on_rotate` on Wayland and XInput 2.4. On Wayland, resting a finger stops a fling where
  the compositor sends hold gestures. Three- and four-finger swipes stay with the desktop.

- `source_tree` rows for a browser's tab list, on both backends:
  `ActionVisibility::HoverOrSelected` keeps a row's actions on the selected row; `.busy(true)`
  shows a spinner where hidden actions sit; `.dimmed(true)` draws icon and title at
  `SOURCE_DIMMED`, as a row the user cannot select now does on both backends; `source_separator(id, name)` is a 24 pt break with an optional name and a rule;
  and `SourceTree::editor(id, field)` puts an app's own field in a row's title slot while it
  renames. `NativeElement::host` carries such an element under a native widget.

- A `source_tree`'s rows join the semantic tree as tree items, with their selected and expanded
  state and bounds on both backends, and each row action is a button named by its tooltip that
  `App::perform` can press. Rows scrolled out of view stay in the tree, marked not visible.
  `SemanticPart` gains `key`, `selected`, `expanded`, `enabled` and nested `children`, and a
  widget answers actions on its parts through `WidgetSemantics::respond_part`.

- `[linux] files`: files and directories copied beside the executable in the AppImage, as
  `[windows] files` does for `Setup.exe`. A `files` entry on either OS can now name a directory,
  which is copied with its tree.
- On AppKit, a row or grid item with a pointer gesture (`.on_tap`, `.on_double_tap`) no longer
  keeps the press from its list: the table or grid still selects, drags and activates, and the
  gesture still fires. Before, such rows could not be selected or opened with the mouse.
- On AppKit, a double click on a grid item reports `ActivateEvent`, as a table's row does.
- On AppKit, a table's first row sits under its header again. From macOS 26 the header floats
  over the rows and AppKit rests the clip view at minus its height; nd counted that height as
  room for rows and scrolled to zero, so the first row hid behind the header.
- On AppKit, an `.inset()` table or list in a content pane takes the inset style: alternating
  row backgrounds that carry on under the last row, and a rounded, inset selection. In a sidebar
  it stays a source list. Its columns give up the padding the style adds, so widths the app
  sized to the pane fit it; `ColumnResized` reports the whole width, as before.
- On AppKit, text in a selected row turns to the selected text colour while the row draws the
  emphasized selection, as a label in an `NSTableCellView` does. Label tones (the text tokens,
  any grey) change; a colour with a hue is the app's and stays.
- On AppKit, source list rows line their titles up: each symbol is centred in a box of one
  width instead of taking its own. A row with a `meter` draws it under its caption, and rows
  with a caption are as tall as their two lines need.
- `slider(..).small()`: the small slider a status bar holds (AppKit's mini control size; the
  other backends ignore it).
- `Feature::ToolbarTitle` (the toolbar shows the window's title beside its items) and
  `Feature::FileIcons` with `Shell::file_icon(path, side)`: the icon the OS shows for a file, as
  PNG bytes, on macOS and Linux. Call it off the main thread.
- On AppKit, a `TabStyle::Strip` tab strip marks its selected tab with the control colour, as
  a window's tab bar does, instead of the accent.

- On AppKit, a right click on a list row with a menu of its own no longer selects the row: the
  menu acts on its row, and the selection (in a browser, the tab on show) stays where it was, as
  on GPUI. A menu around the list still selects the row alone first, which it did not on AppKit.
- GPUI toolbar tabs show which one is selected, in each platform's selector: libadwaita's view
  switcher (icon and label, the selected one on a flat 10% tint) and a macOS preferences toolbar
  (icon over label, the selected icon in the accent) sit in the middle of the row in place of the
  window's title; WinUI's selector bar keeps the caption title at the leading edge and marks the
  selected tab with an accent pill. The tabs were plain labels, and the title read as one more.
  `Toolbar::hide_title` now hides the title on GPUI too.
- A form scrolls to its end under a toolbar that sits outside a scaffold (a settings window's
  tabs over its body). On GPUI the view holding the toolbar is a column of the title row over
  the rest, as on AppKit, where the toolbar takes no part in the content's layout; a `size_full`
  body ran past the window by the row's height, so the form's last rows could not be reached.
- A wheel over a combo box's toggle, a text field's edge button or a date stepper's arrows
  scrolls the form or list the control sits in. Those buttons blocked the wheel along with
  presses, so a form stopped scrolling wherever the pointer crossed one.
- `settings_form::<T>()` returns a `SettingsForm<T>` (an element, as before) that picks sections
  by field name: `.sections(["assistant"])` renders only those, `.without_sections([..])` every
  other row, so one settings struct can fill several settings tabs.
  `.child(section)` adds a section of the app's own after them.

- Heroes go back to the source as it is, or to a fallback. A hero's source is read from what is
  on screen when its flight starts and followed while it goes back, so a presentation closing
  onto a page that is being replaced no longer lands on the old page's card (which, fading out,
  left the hero over whatever stood there on the new page), and one whose card moved lands where
  the card is now. An element on its way out is never a source, and on GPUI one not laid out yet
  is waited for. `.hero_fallback(id)` (called again for more) names elements to use when the
  source is not on screen: the hero flies into the first one there with its frame and corners,
  its source's content hidden, fading as it lands. With neither, going back fades the hero out
  where it is and shrinks it a little.
- GPUI draws each icon as one alpha mask, tinted once. A dimmed icon (a status page's, a
  secondary toolbar button's) showed brighter wherever its strokes crossed, as each stroke was
  its own translucent path; Lucide's round caps and joins now show too, where the paths drew
  square ends.
- Container transforms. A hero now carries its source's look to its own as it flies: corner
  radius, border width and colour and fill interpolate with its frame on the platform spring, so
  a card's ring thins away as it grows into a page instead of staying as an outline. Elements
  inside a hero can follow its flight with `.hero_part(HeroPart::Source | Destination)`: the
  source's content keeps the source's size and fades out over the first 35% of the flight, the
  destination's keeps its final size and fades in from 20% to 60%, so the container is never
  empty, and closing (or turning around mid-flight) plays it back. In `presentation`,
  `.hero_content()` marks a card's content inside the container and `.reveal_with(&state)`
  inside a container is its destination; beside a shared element it fades as before. A hero
  holding parts goes home at once on close instead of waiting for its surroundings to fade.
  Reduce motion crossfades the container over its base without travel.
- Drags lift and spring-load, as in Finder. `Div::lift_on_drag()` carries a picture of the
  element under the pointer, a little larger with a shadow, that shrinks into the target that
  takes the drop or settles back home; under reduce motion it fades. `on_spring_load` on an
  element or a source list fires `SpringLoaded` after a drag rests over it for
  `SPRING_LOAD_DELAY`. `tile_grid(..).fixed_order()` keeps a sorted grid's order: a dragged tile
  stays in its slot, dimmed, and goes to targets elsewhere. Breaking for backends:
  `Backend::drag_preview(window, node, DragPreview, reduce)` replaces the screen point with a
  `DragPreview` (`At`, `Land`, `Gone`). A target no longer hears a drag of itself or of an
  element inside it, and a target on its way out takes no drops. `nd::test` exports
  `DragPreview` and `SPRING_LOAD_DELAY`.
- A drag outlives its source: when a spring-loaded folder replaces the page the source was on,
  backends feed the window's pointer to `App::drag_pointer(window, at, released)`, which
  carries the drag on and ends it on release. A source list scrolls while a drag rests near its
  top or bottom edge, on both backends.
- `Pane::footer(el)` pins `el` at a sidebar's or inspector's foot, under the rest of the pane,
  for a Trash row or a New Folder button. `SourceTree::fit_rows()` makes a source list as tall
  as its rows with nothing to scroll: on AppKit the scroll view has no scroller, no rubber band
  and no toolbar insets and lays out at its rows' height, and on GPUI the list takes its rows'
  height with no scroll view. A one-row list given a fixed height clipped its row on GPUI and
  showed a scroller on macOS. AppKit source lists now hide a legacy scroller while the rows fit.
- `tile_grid` tiles follow a resize that keeps the column count frame for frame (a sidebar
  dragged or sliding, a window resizing), as Finder's do, instead of chasing the width on the
  reflow spring and shrinking mid-resize. New columns still glide the tiles to their slots, and
  a tile's size never animates. Built on `Div::snap_size()`, which keeps point sizes out of an
  element's animation, and on `animate_layout` following a render's moves at once when that
  render passes an instant animation, a glide in flight going on from where it is.
- Reduce motion dissolves instead of jumping, as Apple's guidance asks. A move that would show
  (more than 12 points of offset, size or layout, or a tenth of a scale) fades out where it was
  and back in where it lands; a smaller one (a hover lift, a press dip) takes its place at once;
  an entrance or exit whose pose travels fades from or to nothing; a shared element fades in
  where it lands and out where it is, so a `presentation` crossfades over its base. Paced
  animations and springs run on the platform's fast duration on an ease-out. `tile_grid` tiles
  changing slots dissolve and the grid's height jumps. AppKit panels and the GPUI backend's
  popovers, menus and panels keep their fade (GPUI drops the rise). The GPUI backend now tells
  `glides` under reduce motion too, so a dissolve starts where the element was.
- `ND_REDUCE_MOTION=1` or `0` stands in for the system's reduce motion setting on every
  backend, to watch either mode without changing it.
- A motion started by a key press or drag step after the window sat idle starts now. AppKit
  ran those frames on the last frame's clock, and kept the display link's last tick after
  pausing, so a fade begun from idle was already over on the next tick and looked instant.
- `on_animation_end` waits for the node to be at rest after its frame renders: a value that
  settles in the frame a render starts it again (the next leg of a crossfade) no longer reports
  an end.
- A shared element with no source on screen rises into place as it fades in, and fades out
  where it is going back.
- `ND_ANIMATION_SLOWDOWN` stretches explicit animations and springs too, not only paced ones.
- Menu roles `CloseWindow` (Close, Cmd-W, in File), `Find` (the standard Find submenu, wired to
  the text view's find bar) and `Bold` and `Italic` (Cmd-B and Cmd-I through the focused text
  area). The AppKit Edit menu includes Find, and text areas use the find bar.
- The settings window has a fixed size on macOS, as the system's do.
- `AnimationEnded` is in the prelude.
- `Icon::FolderPlus`.
- `markdown_editor` previews live, as Obsidian and Bear do: outside the paragraphs the selection
  touches (while the area has focus), `#`, emphasis delimiters, backticks and a link's brackets
  and target take no room, a bullet shows as a dot, `- [ ]` and `- [x]` as a box a click ticks
  or clears (one undo step, the selection kept), `>` as a bar, `---` as a hairline and a fenced
  block as a rounded monospace well. The text stays the Markdown, so the caret, selection, copy
  and undo work on the source, and a keystroke restyles one paragraph. Spans carry the new
  `SpanStyle::conceal` and paragraphs `ParagraphStyle::block`; `ConcealedText` maps offsets
  between the source and what shows, and `EditKey::Toggle` asks a styler for a box's edit.
  AppKit makes concealed glyphs zero-advance control glyphs in its layout manager's delegate and
  draws the marks and blocks behind the text; GPUI shapes the shown text and maps hit testing,
  carets and selections back. Markdown takes quiet.md's metrics: 16pt body on a 1.625 leading,
  headings from 1.625em down, and code at 0.8125em.
- `scaffold().content_min_width(points)` keeps the content at least that wide beside the
  sidebar: on macOS the window stops narrowing there while the sidebar shows, and opening the
  sidebar in a narrow window widens it.
- On AppKit a control-click on an element's content raises the menu of the nearest element
  around it that has one: the content's own press went to the gestures around it, so a
  control-click on a card's text opened the card instead of its menu. A control-click on a link
  in text no longer follows the link.
- A context menu leaves out a submenu with nothing in it, and the separators that leaves doubled
  or at an edge: AppKit drew its row with a chevron that opened nothing on hover, as a note's
  Move To did with no folder to move to. A menu left with nothing opens nothing, on every backend.
- On GPUI a window too narrow for its sidebar beside 360 points of content folds the sidebar
  away, as libadwaita's split views collapse at a breakpoint and AppKit's split view collapses
  its sidebar. The sidebar toggle then slides it in over the content, and a press on the
  content beside it closes it. The breakpoint is the window's width against the sidebar's
  `min_w`, so dragging the sidebar wider never folds it.
- A right click on a `source_tree` or `source_list` row on GPUI opens its menu without selecting
  the row: selecting a sidebar row navigates, and the sidebars of Files and Explorer open the menu
  in place, as Finder's does.
- A `source_action` with no `label` draws its icon on GPUI, as a flat button in the row's suffix,
  instead of its tooltip as text.
- `BoxShadow` is in the prelude, so an app can pass shadows of its own to `.shadow(vec![..])`
  instead of only the `shadow_sm()` to `shadow_2xl()` presets.
- `nd::test` exports `DivProps`, so an app's tier 1 test can read a div's look from the
  recording backend (`cx.backend().props(node)`), as it reads `ButtonProps` and `TextProps`.
- On AppKit a hero's first frame draws it on its source: AppKit put the view's layer transform
  back to identity when it synced the geometry of the hero lifted onto the frame view, so for one
  frame the hero showed at its own place, the card's size in the corner of the page it grows into.
  Any offset or scaled view takes its transform again when its layer updates.
- On AppKit `.on_resize` inside a scaffold pane or split pane reports the size the pane gives it
  from its first report: nd places nothing in a pane AppKit has not sized yet, where the first
  layout reported a width and height of 0 and started layout glides from that empty box.
- `.active(|p| p.scale(0.97))` gives a `div` a pose to take while a press on it is held, eased on
  the fast timing, and dropped when the button comes up or the press becomes a drag. Backends
  report presses as `PressChanged`, and `DivProps` gained `active`. AppKit casts `box_shadow`:
  the outer shadow with the widest blur, along the view's corners, from a layer under the view
  when the view clips. The gallery's cards cast a shadow and dip when pressed.
- A `source_tree` or `source_list` on AppKit raises its rows' menus: a right click or a
  control-click on a row asks for that row's `.context_menu`, leaving the selection as it is, as
  Finder's sidebar does, and a middle click reports `SourceMiddleClicked`. A context menu with no
  items opens nothing. The gallery's sidebar has row menus.
- AppKit draws each corner of a `div` at its own radius: corners of one radius (or none) round
  with the layer's masked corners, and corners of different radii cut a shape mask, with the
  border stroked along it. Only the top-left radius applied before.
- AppKit text takes `truncate()` and `line_clamp(n)`: a truncated line ends in an ellipsis
  (`text_ellipsis_start` and `text_ellipsis_middle` cut where they say), and clamped text keeps
  its first `n` lines, the last ending in an ellipsis with `text_ellipsis()`, as on GPUI. Text
  draws again when its size changes, so a label laid out narrow first no longer stays cut there.
- On AppKit a click lands on what is drawn under the pointer: an element moved by `.offset` or
  scaled by `.scale` (a press dip, a layout glide, a hero) takes clicks where it is drawn, not
  where layout put it. A `tile_grid` places its tiles at their slots in layout and glides them
  with `animate_layout`, so a click on the first card no longer opens the last. An element that
  gains `animate_layout` after mounting glides from its next move, not the layout that sees it.
  The gallery has a Tile grid page.
- On the GPUI backend `animate_layout` starts its glide in the frame that moves the element, from
  where it was (it showed at its new place for one frame first), and `exit_to` and
  `animate_layout` work inside a scroll view, where the element vanished or jumped.
  `Backend::layout_frame(node)` lets a backend that lays out itself report a node's frame within
  its parent, and `DivProps` gained `glides`.
- On the GPUI backend an element leaving with `exit_to` takes no pointer input: nothing in it is
  hit, hovered or shows a cursor or tooltip while it animates out.
- `text_area(..).borderless()` (and `markdown_editor(..).borderless()`) drops the field chrome
  for an area that is the page, a document editor filling its window: no bezel, outline, focus
  ring or fill, with the text where a bordered area puts it. On AppKit the scroll, clip and text
  views draw no background; the drawn area keeps a clear border of the look's width.
  `TextAreaProps` gained `borderless`.
- `Div::exit_to(|p| ..)`: an element that drops out of its parent's output stays drawn where it
  stood, out of the layout flow, inert and out of the accessibility tree, while it animates to the
  pose, then goes. The same key back before then turns it around from where it is. Reduce motion
  keeps only the fade. `DivProps` gained `inert`.
- `Div::animate_layout(animation)`: an element that layout moves within its parent glides from
  its old place, on top of its own offset, and turns mid-flight from where it is. Not on its first
  layout; reduce motion jumps.
- `Animation::spring_physics(stiffness, damping)` builds a spring from an integrator's k and c.
- `tile_grid` animates reflows, inserts and removals on `.reflow(animation)`, the platform spring
  by default, and no longer jumps when its width changes. `TILE_SLIDE` is gone.

- `.scale(..)` draws on the GPUI backend: the element and everything in it (fills, borders,
  shadows, text, images, paths and clips) scales about its centre, and its hit area follows what
  is drawn, so press dips and hero transitions shrink and grow as on AppKit. GPUI gained
  `Window::with_element_scale` in nd's fork queue. Text and icons are sampled from their unscaled
  raster while scaled.
- A drawn `source_tree` or `source_list` animates: a folder's rows open as a drawer over the
  theme's fast to normal timing (150 to 250 ms on the macOS look, longer the more rows it shows,
  on a cubic ease-out), each row fading in and rising 4 pt as the edge passes it, while the rows
  below slide down and the disclosure turns; closing plays it back at 0.8 of the time before the
  rows go. The selection slides from row to row as one pill on a stiff spring, and the hover fill
  fades in fast and out slower. With reduce motion the rows only fade and the pill jumps. The
  disclosure is now a drawn triangle, and Fluent's chevron turns instead of swapping (except
  Segoe Fluent Icons on Windows, which swaps at halfway).
- `text_area(..).styles(styler)` styles the text as the user types: the styler gets one paragraph
  and the state the paragraph before handed on, and returns runs (`SpanStyle` with size, weight,
  italic, monospace, colour token, the new `background: Option<TextFill>`, underline,
  strikethrough) and a `ParagraphStyle` (line height, spacing before and after, first-line and
  head indents, in ems). An edit restyles the paragraphs it touched and goes on only while that
  state changes, so a keystroke in a 1M-character document styles one paragraph. AppKit sets the
  attributes on the `NSTextStorage` outside the undo manager; the drawn editor shapes each
  paragraph on its own and only near the viewport. A styler's `edit` may take Return, Tab,
  Shift-Tab and Command-B/I. `.max_measure(points)` keeps the text in a centred column.
- `markdown_editor(id, &state)` (and `Markdown` for `.styles`): live-preview markdown with the
  syntax dimmed in place, headings H1 to H3 scaled, emphasis, strikethrough, code spans and
  fences on a code well, quotes, lists and tasks (a ticked one dimmed and struck), links and
  rules. Return continues a list, task or quote, lifts an empty nested item and clears an empty
  top-level one, Tab and Shift-Tab nest list items, Command-B and Command-I wrap the selection.
- A styled text area keeps Tab and Shift-Tab (`KeyRoles::takes_tab`); Control-Tab moves focus out
  of it. Every text area now keeps Return, which used to press the window's default button.
- The drawn text area takes the app's `.text_size()`, and has undo and redo (Command-Z,
  Shift-Command-Z, Control-Y off macOS), typing within 700 ms folded into one step. AppKit's
  text area takes `.text_size()` too. `TextFieldState::with_text` starts a state with text.
- `WindowKind::Popup` opens a flyout for a tray or menu-bar icon: above other windows, without a
  title row, window controls or taskbar entry, at a fixed size, placed with `origin`. On Windows
  it is a rounded Acrylic tool window; on macOS a floating window with its buttons hidden.
- `PlayerBar::without_song()` leaves the artwork and titles out and keeps the seek bar, the
  transport and the item's controls, in every layout: a bar kept over a now-playing view that
  shows the song itself. The pill no longer loses its seek line that way.
- Drawn menus on the GPUI backend (context menus, `menu_button`) show each row's key binding at
  its trailing edge, read from the app's bindings: "Ctrl+Shift+T", with Super for the platform
  key on Linux. Only Fluent showed them before.
- A drawn `form_row`'s help wraps to the room its control leaves, so a long help line under a
  settings row no longer pushes the control past the window's edge.
- `List::drag_out_files(|key| Option<PathBuf>)`: rows dragged by `drag_rows` out of the app's
  windows carry their files to the app they land in (a browser, a chat app) as a `text/uri-list`,
  on the GPUI backend under Wayland (`Feature::DragFilesOut`). Inside the app the drag is the same
  `drag_rows` drag. `ListProps` gained `drag_files`.
- `List::drag_rows` takes `|key| Option<SharedString>`, and a row whose id is `None` does not
  drag. A press on a row that drags selects it on release, so `on_select` never fires for the
  start of a drag, and an unselected row drags alone without being selected. AppKit tables drag
  their rows in AppKit's dragging session to nd's targets, as source lists already did.
- `.on_scroll_zoom(|e: &ScrollZoomEvent, window, cx| ..)`: a wheel or two-finger scroll with the
  secondary key held (Command on macOS, Control elsewhere) over the element zooms it instead of
  scrolling anything. `e.steps` is in wheel notches, positive to zoom in, and `e.modifiers` the
  keys held. `ScrollInput` gained `modifiers` and `GestureSet` gained `scroll_zoom`.
- A scaffold's inspector on the libadwaita look gets no header bar of its own when the window
  draws no controls over it (a tiling compositor): it runs to the top instead of under an empty
  band.
- `WindowOptions::child_of(ForeignParent)` opens a window over a window of another app, and
  `.modal()` blocks that window's input while it is open: what a file chooser portal backend
  needs to sit on the app that asked. `ForeignParent::from_portal` reads the portal's
  `parent_window` (`wayland:<handle>` or `x11:<xid>`). On Linux the GPUI backend imports the
  handle over xdg-foreign v2 and marks the window modal over xdg-dialog v1 (WM_TRANSIENT_FOR and
  `_NET_WM_STATE_MODAL` on X11); other platforms open it on its own.
- `ndshell::hyprland::Options::xwayland` starts the headless Hyprland with XWayland from its
  config, for a tier 3 test with an X11 client: `Hyprland::x11_display()` names the display and
  `client_env()` carries it as `DISPLAY`.
- `Window::focus_if_lost(id)` focuses `id` after the frame only when nothing mounted holds focus,
  for a view that swaps one list for another without taking the keys out of a text field.
- A scaffold's sidebar on the libadwaita look gets no header bar of its own when nothing sits
  over it and the window draws no controls there (a tiling compositor): it runs to the top
  instead of under an empty band.
- `toolbar().flexible_item(..)` takes the room the header leaves and gives it back first when the
  window narrows, so the items after it stay clear of the inspector on the GPUI backend.
  `ToolbarItemProps` gained `flexible`.
- A focused list, table or grid on the GPUI backend marks its selection with `theme.selection`
  and draws no focus ring round a selected row or round the list itself; the ring shows only on
  a keyboard row the selection does not cover.
- `text.accent` keeps a 1.6:1 step of lightness from `text.primary`, still 4.5:1 on every surface:
  a pastel matugen accent on a dark scheme no longer reads as body text in links, mentions and
  search matches.
- A source list taller than its pane scrolls on the GPUI backend: rows and section headers keep
  their height instead of shrinking into each other.
- `window.scroll_into_view(cx, id)` and `App::scroll_into_view(window, id)` scroll every scroll
  view around an element, horizontal ones included, until it shows. Automation's
  `scrollIntoView` reaches scroll views on the GPUI backend and works on macOS through
  `scrollRectToVisible:`.
- A list, table, grid or tree with a selection is a focus target: `window.focus(id)` reaches it,
  a press keeps nd focus on it, Tab stops on it and bindings of the contexts around it match while
  it has focus. On macOS
  nd focus makes the table or collection view first responder.
- `toolbar().persistent_search(search_field(..))` keeps the field in the header on Linux
  instead of behind the search toggle and bar. `ToolbarItemProps` gained `persistent`.
- `VirtualInput::middle_click`, and `VirtualInput::hold(&[Modifier])` with `release()` for a
  Shift-click or a Control drag in tier 3. `ND_DIAG_WINDOW=1` prints each press as
  `nd: press <button> <modifiers>`.
- Rich text on the GPUI backend takes the text size of the box around it, or the body size, as
  `text` does, instead of 16 px.
- `sidebar().resizable()` and `inspector().resizable()` drag by their inner edge on the GPUI
  backend, between `min_w` and `max_w` (`PANE_MIN_WIDTH` and `PANE_MAX_WIDTH` where unset).
  `Pane::on_resize` reports `PaneResized { width }` on every backend (the split view's divider
  on macOS), and a changed `.width(..)` moves the divider. `PaneProps` gained `resizable`.
- `tab_strip(..).context_menu(|id, menu, window, cx| ..)` and `tab_view(..).context_menu(..)`:
  a menu per tab on the GPUI backend, the tab left unselected. A middle click on a closable
  document tab reports `TabCloseRequested`. `TabStripProps` gained `tab_menus`, and the drawn
  `tab_bar::Bar` gained `menus`.
- `source_tree(..).context_menu(|id, menu, window, cx| ..)` builds a menu per row, the row
  selected first, and `.on_middle_click` reports `SourceMiddleClicked { id }`, on the GPUI
  backend. `SourceTreeProps` gained `row_menus`.
- `source_item(..).caption(..)`, and a source row with a caption over a meter grows to hold both
  on the GPUI backend instead of running into the next row. `SourceItem` gained `caption`.
- Taps, double taps and drags carry the keyboard modifiers held (`TapEvent::modifiers`, a
  `KeyModifiers` with `secondary()`). `.on_middle_click` reports a middle click and
  `.on_navigate` the mouse's back and forward buttons (and the three-finger swipe on macOS).
  `TapEvent` and `DragEvent` gained a field: build a `TapEvent` with `TapEvent::new`.
- Lists, tables and grids on the GPUI backend select as AppKit does: Shift ranges from the
  anchor, Shift with Control adds the range, a click on empty space clears, the arrow keys, Home,
  End and Page Up/Down move and extend, Control+A (Command+A on macOS) selects all, a marquee from empty space in a
  table or grid, and a right click selects the row under it (on macOS too).
  `List::on_selection_change` sees every change, an emptied selection included. `SelectEvent::key`
  is the row the click landed on. `RowsSelected` is now `{ rows, cursor }`
  (`RowsSelected::new(rows)` for the old shape).
- `segmented(..).icons([..])`: icon segments, each option's title its accessible name and
  tooltip (`NSSegmentedControl` images with segment tooltips on macOS). `SelectProps` gained
  `icons`.
- `source_node(..).meter(f)` and `source_item(..).meter(f)`: a capacity bar under the title on
  the GPUI backend, none on macOS, as long as the row's text column whatever the title, badge
  and actions (which share the title's line). `SourceNode` and `SourceItem` gained `meter`.
- Inline rename: `text_field(..).select_on_focus(range)`, `.on_end_editing` (`TextEditingEnded`
  on Return or focus loss) and `.on_cancel` (`TextCancelled` on Escape). A press inside a list
  row's own control no longer selects or activates the row. `TextFieldProps` gained
  `select_on_focus`.
- Drag and drop on the GPUI backend: `List::drag_rows(kind, id)` drags the selection with a
  count badge, `List::accepts_drops`, `.drop_on` and `.on_drop` (`RowDropped`) drop on a row,
  `source_list(..).drops_onto_rows()` and `tab_strip(..).accepts_drops(..)` name the item or tab
  in `DropSlot::on` (on macOS too), and files dragged in from outside reach any target taking
  `DragItem::FILES`, with `FileDrop` still getting the drops no target takes. `DragOver`,
  `Dropped` and `DragSource` carry the modifiers held. `DragItem` gained `ids`, `DropSlot` gained
  `on`, and `DragSource`, `DragOver`, `Dropped` and `SourceTreeProps` gained fields.
- The theme file watcher counts writes only. It read its own reads of FormalShell's
  `theme.json` as changes, so every app re-read the palette about 20 times a second while idle
  (9 CPU ticks a minute for an idle `hello`, now 0). It follows a symlinked file to its target
  and no longer polls.
- `set_items_versioned` and `set_items` on 100k rows: a reorder takes 3.6 ms instead of 31 ms,
  the same rows 0.8 ms instead of 15 ms and 1% of versions bumped 0.8 ms instead of 34 ms
  (release, g815's efficiency cores). The diff, the scroll anchor and per-row re-renders are
  unchanged.
- `tab_strip` with `TabStyle::Strip` on GPUI backends: the strip is the header's surface and the
  selected tab takes the content's surface and joins the content below it, with the bottom line
  under the other tabs only. A group window's own tab bar keeps libadwaita's look.
- Touch works on Wayland: a tap clicks, a drag scrolls, a finger on a title bar moves its window and a
  double tap there is a double click, and a menu can be opened with one.
- Hebrew points and Arabic vowel signs sit on their letters on Linux.
- What is typed right behind a paste goes in behind its text, in text fields, the command palette and
  terminals, also when the other app takes its time to hand the text over. On Wayland a paste from an
  app that does not answer no longer freezes the window for four seconds: nothing is pasted, and the
  log says so.
- Ctrl+X keeps the text when the clipboard did not take it, as on Wayland in a window that has lost the
  focus. What was typed behind it while a paste was waiting is then dropped.
- The crash helper of an app sleeps until the app crashes, hangs, panics or ends. It woke up 100 times
  a second for as long as the app ran, and quit after the first hang bundle or issue report, so a crash
  after that left no `-crash` bundle.
- On Linux, a stack overflow on a thread other than the main one leaves a minidump.
  `nd diagnose` no longer lists a dump that was cut short as one.

## v0.6.1

- Video plays in the GPUI backend: Media Foundation on Windows, GStreamer on Linux (loaded at run
  time). A file that can't play opens in the system player.
- An emoji picker for text fields: the system panel on Windows and macOS, and a built-in picker
  with search, categories, skin tones and recents on Linux.
- Scrolling: Wayland touchpad scrolls report their start and end (GPUI patch 0010), wheel input
  eases on Windows, and only macOS rubber-bands at the edges. A scroll goes to the innermost
  scrollable under the pointer.
- Motion follows each platform: Fluent durations and curves on Windows, hover and press fades,
  popover and panel entrances and exits, and a page transition between views. The OS setting
  that turns animations off is respected on Windows and GNOME.
- Fixes: taps and scrolls reached nothing under an empty overlay, circles drew no content on
  macOS, avatars and images swallowed clicks, double-clicks in scroll views never counted, and
  the web build panicked on `std::time` (now caught by a wasm clippy pass in `nd docs check`).
- The `nd docs` web check waits for the first frame and prints the page console when an embed
  stays blank.

## v0.6.0

The first release of the Rust rewrite. Tags up to v0.5.9 are the Zig framework, kept on branch
`zig`; nothing carries over from it.

- Apps are Rust crates on the `nd` crate. Windows draw through AppKit on macOS and through a
  patched GPUI elsewhere (Linux on Wayland and X11, Windows, and WebAssembly in a browser).
- Components: navigation, forms, media, tabs, panes, dialogs, virtualized lists, tables, grids and
  trees, Lucide and SF Symbols icons, the libghostty-vt terminal, web views (WKWebView, and CEF on
  macOS and Linux).
- Settings in TOML, theme tokens with live matugen reload, IPC, SQLite, plugins, and system APIs:
  dialogs, clipboard, notifications, keychain, tray, media keys and audio.
- Diagnostics: crash and hang bundles with the UI tree, `nd diagnose`, an automation socket and
  an MCP server.
- The `nd` CLI: `new`, `upgrade`, `check`, `test` (three test tiers), `build`, `serve`,
  `package` (macOS .app, .pkg and .dmg, Linux AppImage, Windows Setup.exe), `release` (signed
  delta updates from a self-hosted feed), `docs` and `doctor`.
- `nd new` depends on nd by git tag and points the GPUI patch block at the same tag, with nd's
  `Cargo.lock` as the starting lockfile. `nd upgrade` moves both to a newer tag.
- Known gaps: the Linux AppImage is untested on Linux, Setup.exe registers no file associations
  or URL schemes, and web views on Windows report a missing engine.
