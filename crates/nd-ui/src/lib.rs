//! The app vocabulary: entities and views (GPUI-shaped), elements, the retained tree and
//! reconciler, Taffy layout, the native event queue, nd-owned dispatch and the backend seam.

pub mod actions;
mod animation;
pub mod answers;
mod app;
pub mod backend;
pub mod canvas;
mod container;
pub mod dispatch;
pub mod drag;
mod element;
pub mod events;
mod layout;
pub mod overlay;
mod rich_text;
pub mod semantics;
pub mod styled_text;
pub mod surface;
#[cfg(feature = "test-support")]
pub mod test_app;
#[cfg(feature = "test-support")]
pub mod test_backend;
pub mod transaction;
mod tree;
mod window;

pub use animation::{
    Animation, AnimationEnded, Curve, DISSOLVE_DISTANCE, MotionTokens, Pace, Pose, REDUCED_FADE, Transform,
};
pub use app::{AnyView, App, Context, Entity, EntityId, Render, Subscription, WeakEntity};
pub use canvas::{Canvas, CanvasPath, CanvasProps, CanvasRect, CanvasResized, PaintOp, Painter, PathStep, canvas};
pub use container::ContainerElement;
pub use drag::{
    DragEnded, DragItem, DragOutcome, DragOver, DragOverPhase, DragPoint, DragPreview, DragSource, DropAction,
    DropAnswer, DropFiles, DropHeld, DropSlot, Dropped, SPRING_LOAD_DELAY, SpringLoaded,
};
pub use element::{
    AnyElement, Bezel, Button, ButtonProps, ButtonVariant, ClickEvent, DispatchProps, Div, DivProps, HeroFrom,
    HeroPart, HoverChanged, InteractiveElement, IntoElement, Key, NativeElement, ParentElement, PointerMoved,
    PressChanged, Resized, RootProps, Scope, ScrollbarPolicy, Text, TextProps, WindowControls, WindowControlsProps,
    button, deferred, div, drag_region, h_flex, rich_text, text, v_flex, window_controls,
};
pub use layout::with_titlebar_insets;
pub use nd_core::semantic::{Role, SemanticNode, SemanticTree, SemanticWindow};
pub use nd_core::{FrameTime, NodeId, Point, Rect, Size, WindowId};
pub use nd_gesture as gesture;
pub use nd_gesture::{
    DoubleTapEvent, DragEvent, ForceClickEvent, GesturePhase, Haptic, KeyModifiers, LongPressEvent, MiddleClickEvent,
    NavigateEvent, PinchEvent, RotateEvent, ScrollZoomEvent, SmartMagnifyEvent, SwipeDirection, SwipeEnd,
    SwipePageEvent, TapEvent,
};
pub use nd_gpui::gpui::prelude::FluentBuilder;
pub use nd_gpui::gpui::{
    Action, KeyBinding, KeyContext, Keystroke, Modifiers, OperatingSystem, StyleRefinement, Styled,
};
pub use overlay::{
    DismissCause, Dismissed, Modality, OverlayElement, OverlayKind, OverlayProps, Placement, cover, panel, popover,
    tooltip,
};
pub use rich_text::{LinkClicked, RichText, Span, SpanStyle, TextColor, span};
pub use styled_text::{
    Conceal, ConcealedText, EditKey, MARK_WIDTH, ParagraphStyle, StyledParagraph, Styler, TextBlock, TextEdit,
    TextFill, TextStyler,
};
pub use surface::{InputCounts, SurfaceProps, SurfaceSource, native_surface};
pub use window::{
    CapturePrivacy, ForeignParent, Titlebar, TitlebarInsets, Window, WindowHandle, WindowKind, WindowOptions,
    centred_over, title_bar_on_a_display,
};

/// What an app imports: the vocabulary plus GPUI's geometry and colour helpers.
pub mod prelude {
    pub use crate::drag::{
        DragEnded, DragItem, DragOutcome, DragOver, DragOverPhase, DropAction, DropAnswer, DropFiles, DropSlot,
        Dropped, SpringLoaded,
    };
    pub use crate::overlay::{
        DismissCause, Dismissed, Modality, OverlayKind, Placement, cover, panel, popover, tooltip,
    };
    pub use crate::surface::{SurfaceSource, native_surface};
    pub use crate::{
        Animation, AnimationEnded, Canvas, CanvasPath, Curve, LinkClicked, Painter, Pose, RichText, Span, TextColor,
        canvas, rich_text, span,
    };
    pub use crate::{
        AnyElement, AnyView, App, Button, ClickEvent, Context, Div, Entity, EntityId, FluentBuilder,
        InteractiveElement, IntoElement, NativeElement, ParentElement, Render, ScrollbarPolicy, Styled, Subscription,
        Text, WeakEntity, Window, WindowHandle, WindowOptions, button, deferred, div, drag_region, h_flex, text,
        v_flex, window_controls,
    };
    pub use nd_gesture::{
        DoubleTapEvent, DragEvent, ForceClickEvent, GesturePhase, Haptic, KeyModifiers, LongPressEvent,
        MiddleClickEvent, NavigateEvent, PinchEvent, RotateEvent, ScrollZoomEvent, SmartMagnifyEvent, SwipeDirection,
        SwipeEnd, SwipePageEvent, TapEvent,
    };
    pub use nd_gpui::gpui::{
        AbsoluteLength, BoxShadow, DefiniteLength, FontWeight, Hsla, Length, Pixels, Rems, Rgba, SharedString, hsla,
        point, px, relative, rems, rgb, rgba, size,
    };
}
