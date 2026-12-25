+++
title = "Live activities"
description = "Show how far a download, a build, a timer or a call is outside your app's windows, from its start to its end, with System::activities()."
+++

An activity is work that goes on while the user does something else: a copy, a build, a timer, a
recording, a call, a delivery. The app says what it is and how far it is, and the desktop draws
it. When it ends, an ordinary notification stays.

The system example has a row of buttons that copy a file that isn't there.

<!-- docs:example system -->

## Start, update and end

`Activity::new` takes an id that you choose. `activities().set` starts the activity, and replaces
what it shows when you call it again with the same id. Every call holds the whole activity. `end` takes how it ended: `Done` or
`Failed` with the notification that stays, or `Cancelled`, which leaves nothing.

<!-- docs:snippet examples/system/src/lib.rs#activity -->

You can call `set` as often as you like, for every block of a copy. nd sends at most four updates
a second for each activity, and always the last one. An activity that hasn't changed sends
nothing.

An activity has a kind, a title, and optionally:

| Method | What it sets |
| --- | --- |
| `.detail(..)` | A line under the title |
| `.short(..)` | Text for the smallest place, such as a panel. Up to 7 characters show everywhere |
| `.progress(..)` | How far it is, see below |
| `.phase(..)` | `Running`, `Paused`, or `NeedsUser` when it waits for an answer |
| `.action(id, title)` | A button. The first two show |
| `.private()` | On a locked screen, only the app's name and the progress show. `Live` desktops alone do this |

`ActivityProgress` is a `Fraction`, `Bytes`, a `Step`, or `Working` when there's no measure.
`Until` and `Since` hold a time, and the desktop counts from there, so a timer needs one call and
not one a second.

## Presses

A press arrives as `SystemEvent::Activity`, with the id of the button, or with no action for the
activity itself. The app decides what follows. Pressing Cancel ends nothing by itself.

<!-- docs:snippet examples/system/src/lib.rs#activity-events -->

A press on the notification that stays is a `SystemEvent::NotificationClicked`. Its id is the
activity's, and it carries the notification's `data`.

## What works where

`activities().reach()` answers what the running desktop shows:

| Desktop | `reach()` | While it runs | At the end |
| --- | --- | --- | --- |
| Dwerg | `Live` | All of it | It turns into the notification |
| KDE Plasma | `Progress` | A job with the title, detail and progress | A notification |
| GNOME and other Linux desktops | `Notification` | Progress on the dock icon, in docks that draw it | A notification |
| Linux without a session bus or a notification server | `Off` | Nothing | Nothing |
| macOS, Windows, web | `Off` | Not yet | Nothing |

- Where `reach()` is `Off`, `set` and `end` fail with `Error::Unsupported`. On macOS, Windows and
  the web `nd::platform::has(Feature::LiveActivities)` is false as well. Show the end with `notifications()` there.
- While a server restarts, `reach()` keeps its answer and `set` waits for the server's return. `end`
  with a notification then fails with `Error::Unsupported` too if nothing takes notifications.
- `.private()` has no effect where `reach()` isn't `Live`. Leave out what a locked screen must not
  show there.
- Plasma has only buttons of its own. An action with the id `cancel` becomes its Cancel button,
  and `pause` or `resume` its Pause button, if the activity has them when it starts.
- A dock has one bar for an app. With several activities it shows their mean.
- When the shell restarts, nd sends the running activities again. After a restart of the session bus
  it does so with your next call.
- Activities end with the app on Linux.

The Linux ways are tested against scripted servers on a private D-Bus, not yet against a running
Plasma or Dwerg.

## Testing

`System::fake()` keeps the running activities in `fake.state().activities`, and
`fake.emit(SystemEvent::Activity { .. })` is a press. See [testing](../tooling/testing.md).
