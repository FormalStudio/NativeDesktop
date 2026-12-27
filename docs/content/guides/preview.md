+++
title = "File preview"
description = "Show pictures, video, audio, PDF, Markdown, source and more with nd::preview, in a window, a pane or over a window's content."
+++

`nd::preview` shows a file: a picture with zoom, a video or a song with its controls, PDF pages,
rendered Markdown, source with its syntax colored. It is behind the `preview` feature of `nd`:

```toml
nd = { version = "..", features = ["preview"] }
```

<!-- docs:example preview -->

One type, `Preview`, has three forms:

| Form | Where it goes | Differences |
| --- | --- | --- |
| `Form::Window` | A window of its own, from `nd::preview::open`, as Quick Look and Sushi have | Has a header and a footer, and fullscreen. Plays right away. Space closes it. |
| `Form::Pane` | An element in the app's window | Has only the content and its controls. Nothing plays until the user asks. Space plays. |
| `Form::Overlay` | Inside a `cover(..)` over the window's content | Has its own header with a close button. Plays right away. |

Keep the previews in your state:

<!-- docs:snippet examples/preview/src/lib.rs#state -->

<!-- docs:snippet examples/preview/src/lib.rs#new -->

A pane is an element like any other:

<!-- docs:snippet examples/preview/src/lib.rs#pane -->

A window opens over its parent. It is sized for the first item, and after that it keeps the size
that the user gave it, until the app quits:

<!-- docs:snippet examples/preview/src/lib.rs#open -->

## Items

The app owns the list. An `Item` has an id, a name, and its `Content`:

| `Content` | Shows |
| --- | --- |
| `Absent` | The stand-in, if there is one |
| `Loading(Option<f32>)` | The stand-in under a spinner, or under a ring when the fraction is known |
| `Failed(reason)` | The reason, and a button that sends `Event::Retry` |
| `Ready(Data::Path(..))`, `Ready(Data::File { .. })`, `Ready(Data::Bytes { .. })` | The file |

`stand_in` is a thumbnail or a video's poster. With `pixels`, it takes the size the picture will
have, so nothing moves when the picture arrives. `icon` (a picture, or an `Icon`) and `facts` show
for a file that has nothing else to show, and the facts also show in the window's footer. Without
an `icon` the file gets the one of its type.

`set_items` replaces the list at any time. The current item stays current by its id, and it keeps
its zoom and its playback. If the item is gone, the one now in its place becomes current.

An app with a long list can hand over only the items around the current one and set
`set_place(Some((3, 120)))` for the footer.

## A picture of a video

`nd::preview::poster` takes one picture of a video, for a thumbnail, a message or an item's
`stand_in`:

<!-- docs:snippet examples/preview/src/lib.rs#poster -->

It is the key frame nearest to the time you give, or the first frame at zero, turned upright and
scaled to fit the side you give, 4096 pixels at the most. `Poster` has the pixels as RGBA, the size
of the video and its duration. `poster.image(key)` is an `ImageSource` for `image()`.

- The call returns at once, and the closure runs on the UI thread. Drop the `PosterTask` to give up.
- nd keeps nothing. Keep the picture yourself, by the file's path and its time of change.
- Three videos are read at a time, and the others wait without a thread. Ask for what is on screen.
- A video that is written while it is read is read again, up to three times, and then taken as it comes. No
  more of it is read than it had when it was opened.
- On a thread of your own, `nd_preview::poster` does the same and blocks.

The helper decodes the video, in the sandbox [below](#files-from-strangers) and with the limits that
hold for playback. It uses no graphics card. A video that is too large, holds too many tracks or
can't be read within 15 seconds gives a `Trouble`. The helper finds GStreamer's plugins where the
app does, by the same `GST_PLUGIN_*` variables, and keeps its registry in the app's cache folder.
This works on Linux. On macOS, Windows and the web the answer is `Trouble::Unsupported`.

## Events and actions

The preview does nothing to files. It tells the app what the user asked for:

<!-- docs:snippet examples/preview/src/lib.rs#events -->

`Event::Current` is the time to fetch an item's content, and `Event::CannotPlay` says that the
platform can't decode it. The handler runs after the update that caused the event, so it can change
the preview.

`set_actions` gives the header its buttons and the content its context menu. `ItemAction::copy()`,
`save()` and `open(app)` also answer to their keys. An action is disabled until the item's content is
ready, unless it is `any_state()`. `confirm(action, "Copied", cx)` shows on the button that it
worked. `fail(action, "The disk is full", cx)` says over the content that it did not. The message
stays until the user dismisses it, the action works, or another item comes.

`reload` reads the current item's file again after it changed. The old content stays until the new
content is ready.

An app that looks at files before it shows them hands over `Data::File { path, state }`. `state` has
the `FileStamp` the app found, and `most`, the bytes that may be read of any other state. A file that is
in another state by the time it is opened, and longer than `most` then, is not read.

An item with another path, state, name or type is a new request. The preview reads it at once and drops
what it was reading for the one before. The content on screen stays meanwhile only if it has the same
path, name and type, and the new state allows it. A picture stays until the next one is decoded, under the
same terms. The title and the facts change together with the content. The same request again reads a file
only if it was not found in the state you asked for. `Item::file` and `Data::Path` say no state, so the
preview looks at such a file for each request, and reads it if it is in another state than on screen.

`Event::Changed` says, once for each request, that the app should look at the file again:

- The file is in another state and longer than `most`. The preview shows "This file has changed" in
  place of the content.
- The file was written during three reads in a row, as a log or a download may be. The preview shows the
  last read. It is never longer than the file was when it was opened, but parts of it may be from
  different moments.

A video or a song is played from the file itself. On Linux the player opens the file that was read, even
if another one has taken its place. With `most` set, it plays the file as far as it went when it was opened,
and without it a recording under way plays as far as it has come. If you set `most` while such a recording
plays, it stops, and the preview reads the file again. On macOS the player opens a clone of the file as it
was, which takes no space.

Windows and disks without clones, such as an exFAT drive, only have the path. With `most` set, the player
there gets a copy of the file as it was, up to 256 MiB, and a longer one is `Trouble::TooLarge`. Without it
the player opens the path. The preview reads the file each time the user comes to it, and when it does not
play, looks at whether it is still the same one before it says so.

A file on a dead disk or server can hang whoever reads it. The preview gives a read up after 30 seconds,
and a newer request does not wait for it. No more than eight threads read the files of previews, those that
hang included. A file that comes after them waits two seconds for one of them, and then says that it took
too long to read. Posters have three threads of their own. Pictures are opened on eight others, and those
whose file is open already are read on four more, so a file that hangs holds up no picture that is in memory
or was opened before. What nobody asks for any more waits for none of these threads.

## The desktop's own preview

`nd::system::quick_look(window, items, index, cx)` shows files in the preview that the system has, so
Space looks the same in every app:

| System | Shows them in |
| --- | --- |
| macOS | Quick Look |
| Linux, where a program owns `org.dwerg.FilePreview` | That program, over your window. D-Bus starts it |
| Other Linux desktops | `nd::preview` in a window of the app, with the `preview` feature |
| Windows, web, and Linux without the feature | Nothing. It returns `false` |

A second call shows the new files in the same preview, or over the other window if you name another.
`close_quick_look()` closes it, and it closes with your window. If the desktop's program does not
take the files within five seconds, the app shows them itself, as on a desktop without one.
`quick_look_open()` tells whether it is open. On Linux `on_quick_look(cx, ..)` hears
`QuickLookEvent::Moved` when the user goes to another file, so that your list can follow, and
`QuickLookEvent::Closed`.

A program that shows files for others opens its window with `nd::preview::open_for`. It takes the other
program's window and its activation token, which both come over D-Bus.

## Keys and gestures

| Input | Does |
| --- | --- |
| Space | Closes the window, as in Sushi and Quick Look. Plays and pauses in the other forms, unless `set_space_closes(true)`. On a focused button, it presses the button. |
| Escape | Leaves fullscreen, then closes the window or the overlay |
| P or K | Plays and pauses |
| Left, Right | The previous and the next item. With a single item that plays, 5 seconds back and forward. |
| Shift+Left, Shift+Right | 5 seconds back and forward |
| Shift+Up, Shift+Down | Louder and quieter |
| Up, Down | Previous and next item. With one item, they scroll its document. |
| Page Up, Page Down, Home, End | Scroll a document |
| M | Mutes |
| Tab, Shift+Tab | Moves through the buttons |
| F or F11 | Fullscreen |
| `+`, `-`, `0`, `1` | Zoom in and out, fit, and 100% |
| Ctrl+R, Ctrl+Shift+R (Command on macOS) | Turn a picture |
| Enter, Ctrl+C, Ctrl+S | The open, copy and save actions |

A pinch, or the wheel with Ctrl, zooms pictures, PDF pages, text and Markdown about the pointer.
Two fingers pan what is zoomed, and past its edge or at fit they swipe to the next item. A double
click switches between fit and 100%. In a window, it switches a video to fullscreen. Two fingers
turning by more than 45 degrees turn a picture. Videos don't zoom.

| Input | macOS | Linux on Wayland | Linux on X11 | Windows |
| --- | --- | --- | --- | --- |
| Pinch | Yes | Yes | XI 2.4 | Yes |
| Swipe between items | Yes | Yes | Yes | Yes |
| Turn | Yes | Yes | XI 2.4 | No |

A drag from a picture that fits, a song, a video or a file's icon carries the file out of the window,
where `nd::platform::has(Feature::DragFilesOut)`. Content from `Data::Bytes` has no file to carry.

With reduced motion, items change without sliding, and zoom steps don't animate.

## Formats

A file that can't be shown keeps its icon and facts, with the reason under them.

| Kind | Built in | From the system |
| --- | --- | --- |
| Pictures | PNG and APNG, JPEG, GIF, WebP, HEIC and HEIF, TIFF, BMP, ICO, SVG, QOI, PNM, HDR, DDS, and the JPEG inside a camera's RAW file | AVIF and JPEG XL, and what else macOS and Windows can decode |
| Video | | What the system plays: GStreamer on Linux, AVFoundation on macOS, Media Foundation on Windows |
| Audio | Tags and cover art | Playback, as for video |
| PDF | All pages | |
| Markdown | Tables, task lists, and front matter, with a switch to the source | |
| Text and source | Syntax colors for the common languages. HTML shows as source and never runs. | |
| CSV and TSV | A table, with a switch to the source | |
| Archives | The names in ZIP, TAR and compressed TAR files | 7z, RAR and other kinds, through libarchive |
| Fonts | A specimen of TTF, OTF and TTC | |

Colors follow the profile in a picture, and pictures are turned the way their EXIF data says.
Animated AVIF shows its first frame. Office documents and EPUB have no preview. See
[packaging](packaging.md#linux) for what a Linux package should depend on.

## Files from strangers

The preview is safe to point at a file that came from someone else, such as an attachment:

- A second process, the helper, reads the file: pictures of every format, PDF files, fonts,
  archives, a song's tags, a video's poster, text, Markdown, and tables. It has a memory limit and a
  deadline, and it ends when the item changes. If it fails, the preview says why, and offers **Try
  again** where that can help.
- The helper runs in a sandbox. It gets the one file, already open, and can't open another of the
  user's, connect to anything, or start a program. It sees none of the app's own environment
  variables. On Linux that is seccomp and Landlock, on macOS a sandbox profile, and on Windows an
  AppContainer in a job. Where Windows can't start the container, the helper runs with a restricted
  token instead. The network is open to that one, so it uses no decoder of the system: AVIF, JPEG XL,
  HEIC that the built-in reader can't take, 7z and RAR then show their icon and facts.
- The app checks what the helper sends: the size it asked for, the number of rows, the length of a
  line. A picture over 256 megapixels is refused.
- A file plays only if it starts as a recording does. A playlist with the name of a video does
  not, and a local recording can't make the player fetch anything from the network.
- Pictures in Markdown load from the file's folder and the folders in it. A picture on the web shows
  as a link, and nothing is fetched. A web link opens in the browser. A link to a file shows it in
  the file manager and does not open it.
- Text, tables, Markdown and archive listings are read up to a size limit.

The app's own process looks only at a file's name and first bytes, to tell what it is and how large
a picture is. On the web everything runs in the page.

**Video and audio are not sandboxed.** They play in the platform's player, inside the app's own
process and with the app's rights, and a video or a song opens as soon as it shows, before anyone
presses play. On Linux GStreamer gets only its plugins for common formats: MP4 and MOV, Matroska and
WebM, AVI, Ogg, FLV, MPEG, MP3, AAC, FLAC, Opus, Vorbis, WAV, AIFF, AMR and CAF, with H.264, HEVC,
VP8, VP9, AV1 and MPEG-4 video. It plays no picture larger than 8192 by 4352, refuses a file with
more than 64 tracks, and does not draw the subtitles inside a file. CAF plays with Opus, AAC or
uncompressed sound in it, up to 8 channels. AMR plays from a file of its own, and stays silent as
the sound of a video. An app that shows files from strangers and must not trust a media decoder can
hand those files over without a preview.

The helper is the app's own executable, started again, and `Application::new` takes over in it. What
`main` does before that call runs in the helper too, so make the `Application` first. A thread that
was started earlier, a tokio runtime's for example, can end the helper, and the file it was reading
doesn't show.
