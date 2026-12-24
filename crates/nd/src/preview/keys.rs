//! The preview's keys. In its window Space closes, as in Sushi and Quick Look; what plays pauses
//! with P, Sushi's key, or K. The arrows move through a list, and seek where one item stands
//! alone, Quick Look's way.

use crate::prelude::*;

pub(super) const CONTEXT: &str = "NdPreview";

actions!(
    nd_preview,
    [
        Space, Leave, Close, Next, Previous, Down, Up, PageDown, PageUp, Start, End, SeekOn, SeekBack, PlayPause, Mute,
        Louder, Quieter, Press, Fullscreen, ZoomIn, ZoomOut, ZoomFit, ZoomActual, TurnRight, TurnLeft, Copy, Save,
        Open, Around
    ]
);

/// An app's action on the current item, from the context menu.
#[derive(Clone, PartialEq, Debug, Action)]
#[action(namespace = nd_preview, no_json)]
pub(super) struct Run(pub SharedString);

struct Bound;

pub(super) fn bind(cx: &mut App) {
    if cx.has_global::<Bound>() {
        return;
    }
    cx.set_global(Bound);
    macro_rules! keys {
        ($($action:ident: $($key:literal)+;)+) => {
            cx.bind_keys([$($(KeyBinding::new($key, $action, Some(CONTEXT)),)+)+])
        };
    }
    keys! {
        Space: "space";
        Leave: "escape";
        Close: "secondary-w";
        Next: "right";
        Previous: "left";
        Down: "down";
        Up: "up";
        PageDown: "pagedown";
        PageUp: "pageup";
        Start: "home";
        End: "end";
        SeekOn: "shift-right";
        SeekBack: "shift-left";
        PlayPause: "p" "k";
        Mute: "m";
        Louder: "shift-up";
        Quieter: "shift-down";
        Press: "enter";
        Fullscreen: "f" "f11";
        ZoomIn: "+" "=" "secondary-+" "secondary-=";
        ZoomOut: "-" "secondary--";
        ZoomFit: "0" "secondary-0";
        ZoomActual: "1" "secondary-1";
        TurnRight: "secondary-r";
        TurnLeft: "secondary-shift-r";
        Copy: "secondary-c";
        Save: "secondary-s";
        Open: "secondary-o";
        Around: "tab" "shift-tab";
    }
}
