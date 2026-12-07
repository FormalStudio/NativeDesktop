//! The semantic side of the UIKit backend: probes read live state off the views, semantic
//! actions go through each control's own action or its props' answer, and captures render the
//! window's layer tree. UIKit has no public way to post a touch, so synthetic pointer input is
//! delivered as the recognizer or control under the point would report it, and keys go to the
//! first responder's `UIKeyInput`.
//!
//! Coordinates are the window content's: the root view's content, inside the safe area.

use std::ptr::NonNull;

use block2::RcBlock;
use nd_core::{NodeId, Point, Rect, WindowId};
use nd_ui::semantics::{
    ActionError, Capture, MouseButton, PointerPhase, Probe, SemanticAction, SyntheticInput, WindowState,
};
use objc2::rc::Retained;
use objc2::{AnyThread, Message, msg_send, sel};
use objc2_core_foundation::{CGPoint, CGRect};
use objc2_foundation::NSString;
use objc2_ui_kit::{
    UIButton, UIControl, UIControlEvents, UIGraphicsImageRenderer, UIGraphicsImageRendererContext, UIScrollView,
    UISwitch, UIView,
};

use super::{Native, State, UiKitBackend};
use crate::views::NdLayerView;

fn rect(r: CGRect) -> Rect {
    Rect::new(r.origin.x as f32, r.origin.y as f32, r.size.width as f32, r.size.height as f32)
}

fn not_actionable(why: impl Into<String>) -> ActionError {
    ActionError::NotActionable(why.into())
}

/// The nearest scroll view holding `view`, itself included.
fn enclosing_scroll(view: &UIView) -> Option<Retained<UIScrollView>> {
    let mut at = Some(view.retain());
    while let Some(v) = at {
        if let Ok(scroll) = v.clone().downcast::<UIScrollView>() {
            return Some(scroll);
        }
        at = v.superview();
    }
    None
}

/// The view under `view` that has first responder status, if any.
fn first_responder(view: &UIView) -> Option<Retained<UIView>> {
    if view.isFirstResponder() {
        return Some(view.retain());
    }
    view.subviews().iter().find_map(|v| first_responder(&v))
}

impl State {
    fn record(&self, window: WindowId) -> Result<&super::WindowRecord, ActionError> {
        self.windows.get(&window).ok_or(ActionError::WindowGone)
    }
}

impl UiKitBackend {
    pub(super) fn probe_node(&self, node: NodeId) -> Probe {
        let mut probe = Probe::default();
        let Ok(state) = self.0.try_borrow() else { return probe };
        let Some(native) = state.nodes.get(&node) else { return probe };
        let view = match native {
            Native::Overlay(o) => Some(&**o.content as &UIView),
            _ => native.view(),
        };
        if let Some(view) = view
            && let Some(record) = state.node_window.get(&node).and_then(|w| state.windows.get(w))
            && view.window().is_some()
        {
            let content = record.root.content();
            probe.bounds = Some(rect(content.convertRect_fromView(view.bounds(), Some(view))));
            let mut hidden = view.isHidden() || view.alpha() == 0.;
            let mut at = view.superview();
            while let Some(v) = at
                && !hidden
            {
                hidden = v.isHidden() || v.alpha() == 0.;
                at = v.superview();
            }
            probe.visible = Some(!hidden);
        }
        match native {
            Native::Button(b) => {
                probe.enabled = Some(b.button.isEnabled());
                probe.name = b.button.configuration().and_then(|c| c.title()).map(|t| t.to_string());
            }
            Native::Control(c) => c.control.probe(&mut probe),
            Native::Custom(c) => c.probe(&mut probe),
            _ => {}
        }
        probe
    }

    pub(super) fn window_state_of(&self, window: WindowId) -> Option<WindowState> {
        let state = self.0.try_borrow().ok()?;
        let record = state.windows.get(&window)?;
        let ui = record.root.window()?;
        let f = ui.frame();
        let key = ui.isKeyWindow() && record.nav.presentedViewController().is_none();
        Some(WindowState {
            key,
            main: key,
            visible: !ui.isHidden(),
            frame: Some(Rect::new(f.origin.x as f32, f.origin.y as f32, f.size.width as f32, f.size.height as f32)),
            // An iOS window fills its scene, which is the whole screen on an iPhone.
            fullscreen: true,
            entering_fullscreen: false,
        })
    }

    /// A forms control answers the way its props say the control would, through the event
    /// queue; a custom widget acts itself.
    fn perform_control(&self, node: NodeId, action: &SemanticAction) -> Option<Result<(), ActionError>> {
        let state = self.0.borrow();
        if let Some(Native::Custom(c)) = state.nodes.get(&node) {
            return c.perform(action);
        }
        let Some(Native::Control(c)) = state.nodes.get(&node) else { return None };
        if let SemanticAction::Type(text) = action {
            return Some(type_into(c.control.focus_view(), text));
        }
        let response = c.kind.respond(&*c.props, action)?;
        Some(response.map(|event| {
            state.events.emitter(node).emit_boxed(event);
            state.wake.wake();
        }))
    }

    /// The node's center in its window's content coordinates.
    fn center(&self, node: NodeId) -> Result<(WindowId, Point), ActionError> {
        let probe = self.probe_node(node);
        let state = self.0.borrow();
        let window = state.node_window.get(&node).copied().ok_or_else(|| not_actionable("not in a window"))?;
        let b = probe.bounds.ok_or_else(|| not_actionable("no view on screen"))?;
        Ok((window, Point { x: b.origin.x + b.size.width / 2., y: b.origin.y + b.size.height / 2. }))
    }

    pub(super) fn perform_action(&mut self, node: NodeId, action: &SemanticAction) -> Result<(), ActionError> {
        if !matches!(action, SemanticAction::Focus | SemanticAction::ScrollIntoView)
            && let Some(result) = self.perform_control(node, action)
        {
            return result;
        }
        match action {
            SemanticAction::Click | SemanticAction::DoubleClick => {
                let count = if *action == SemanticAction::DoubleClick { 2 } else { 1 };
                let state = self.0.borrow();
                if let Some(Native::Button(b)) = state.nodes.get(&node) {
                    if !b.button.isEnabled() {
                        return Err(not_actionable(format!("{node:?} is disabled")));
                    }
                    for _ in 0..count {
                        b.press();
                    }
                    return Ok(());
                }
                drop(state);
                let (window, at) = self.center(node)?;
                if self.tap(window, at, count)? {
                    Ok(())
                } else {
                    Err(not_actionable(format!("nothing at {node:?}'s center takes a tap")))
                }
            }
            SemanticAction::Focus => {
                let state = self.0.borrow();
                let view = match state.nodes.get(&node) {
                    Some(Native::Control(c)) => c.control.focus_view().retain(),
                    Some(n) => n.view().ok_or_else(|| not_actionable("no view"))?.retain(),
                    None => return Err(not_actionable("no such node")),
                };
                drop(state);
                if !view.canBecomeFirstResponder() {
                    return Err(ActionError::Unsupported(format!("{node:?} takes no keyboard focus")));
                }
                if view.becomeFirstResponder() { Ok(()) } else { Err(not_actionable("focus refused")) }
            }
            SemanticAction::ScrollIntoView => {
                let view = self.view(node).ok_or_else(|| not_actionable("no view"))?;
                let mut at = view.superview();
                while let Some(v) = at {
                    if let Some(scroll) = enclosing_scroll(&v) {
                        let r = scroll.convertRect_fromView(view.bounds(), Some(&view));
                        scroll.scrollRectToVisible_animated(r, false);
                        at = scroll.superview();
                    } else {
                        break;
                    }
                }
                Ok(())
            }
            SemanticAction::Scroll { dx, dy } => {
                let state = self.0.borrow();
                let scroll = match state.scrolls.get(&node) {
                    Some(s) => s.scroll.clone(),
                    None => {
                        let view =
                            state.nodes.get(&node).and_then(Native::view).ok_or_else(|| not_actionable("no view"))?;
                        enclosing_scroll(view)
                            .ok_or_else(|| not_actionable(format!("{node:?} is in no scroll view")))?
                    }
                };
                drop(state);
                // The offsets run from the top inset (the bars a scroller sits under) to the end
                // of the content plus the bottom inset.
                let (size, bounds, offset) = (scroll.contentSize(), scroll.bounds().size, scroll.contentOffset());
                let inset = scroll.adjustedContentInset();
                let x_end = (size.width + inset.right - bounds.width).max(-inset.left);
                let y_end = (size.height + inset.bottom - bounds.height).max(-inset.top);
                let to = CGPoint::new(
                    (offset.x + f64::from(*dx)).clamp(-inset.left, x_end),
                    (offset.y + f64::from(*dy)).clamp(-inset.top, y_end),
                );
                scroll.setContentOffset_animated(to, false);
                Ok(())
            }
            SemanticAction::RightClick | SemanticAction::Hover => {
                Err(ActionError::Unsupported(format!("{action:?}: a touch screen has no pointer for it")))
            }
            SemanticAction::SetValue(_) | SemanticAction::Type(_) => {
                Err(ActionError::Unsupported(format!("{action:?}: {node:?} is no UIKit control that takes it")))
            }
        }
    }

    /// The view under `at` in the window's content, deepest first.
    fn hit(&self, window: WindowId, at: Point) -> Result<(Retained<UIView>, Retained<UIView>), ActionError> {
        let state = self.0.borrow();
        let content: Retained<UIView> = Retained::into_super(state.record(window)?.root.content().retain());
        let p = CGPoint::new(at.x.into(), at.y.into());
        let hit = content.hitTest_withEvent(p, None).ok_or_else(|| not_actionable(format!("nothing at {at:?}")))?;
        Ok((content, hit))
    }

    /// A tap at `at`, as the control or the node's tap recognizer under it reports one.
    fn tap(&self, window: WindowId, at: Point, count: u32) -> Result<bool, ActionError> {
        let (_, hit) = self.hit(window, at)?;
        let mut view = Some(hit);
        while let Some(v) = view {
            if let Some(control) = v.downcast_ref::<UIControl>() {
                if !control.isEnabled() {
                    return Err(not_actionable("the control under the point is disabled"));
                }
                if let Some(switch) = v.downcast_ref::<UISwitch>() {
                    switch.setOn_animated(!switch.isOn(), true);
                    switch.sendActionsForControlEvents(UIControlEvents::ValueChanged);
                } else if v.downcast_ref::<UIButton>().is_some() {
                    control.sendActionsForControlEvents(UIControlEvents::PrimaryActionTriggered);
                } else {
                    return Err(ActionError::Unsupported(format!(
                        "a tap on {}: drive it with a semantic action",
                        v.class().name().to_string_lossy()
                    )));
                }
                return Ok(true);
            }
            if let Some(layer) = v.downcast_ref::<NdLayerView>()
                && layer.tap(at, count)
            {
                return Ok(true);
            }
            view = v.superview();
        }
        Ok(false)
    }

    pub(super) fn post(&self, window: WindowId, input: &SyntheticInput) -> Result<(), ActionError> {
        match input {
            SyntheticInput::Pointer { button: MouseButton::Right | MouseButton::Middle, .. } => {
                Err(ActionError::InputUnsupported)
            }
            SyntheticInput::Pointer { phase: PointerPhase::Move, .. } => Ok(()),
            SyntheticInput::Pointer { phase: PointerPhase::Down, at, .. } => {
                let (content, hit) = self.hit(window, *at)?;
                let mut view = Some(hit);
                while let Some(v) = view {
                    if let Some(layer) = v.downcast_ref::<NdLayerView>() {
                        layer.press(Some(
                            layer.convertPoint_fromView(CGPoint::new(at.x.into(), at.y.into()), Some(&content)),
                        ));
                    }
                    view = v.superview();
                }
                Ok(())
            }
            SyntheticInput::Pointer { phase: PointerPhase::Up, at, click_count, .. } => {
                let (_, hit) = self.hit(window, *at)?;
                let mut view = Some(hit);
                while let Some(v) = view {
                    if let Some(layer) = v.downcast_ref::<NdLayerView>() {
                        layer.press(None);
                    }
                    view = v.superview();
                }
                self.tap(window, *at, (*click_count).max(1)).map(|_| ())
            }
            // A drag is a pan recognizer's, whose touches UIKit lets no app make.
            SyntheticInput::Drag { .. } => Err(ActionError::InputUnsupported),
            SyntheticInput::Key(keystroke) => {
                let content: Retained<UIView> =
                    Retained::into_super(self.0.borrow().record(window)?.root.content().retain());
                let responder =
                    first_responder(&content).ok_or_else(|| not_actionable("nothing has keyboard focus"))?;
                let m = &keystroke.modifiers;
                if m.control || m.alt || m.platform || m.function {
                    return Err(ActionError::Unsupported("key commands with modifiers".into()));
                }
                match keystroke.key.as_str() {
                    "backspace" => delete_backward(&responder),
                    "enter" => type_into(&responder, "\n"),
                    "space" => type_into(&responder, " "),
                    "tab" => type_into(&responder, "\t"),
                    key if key.chars().count() == 1 => {
                        let typed = keystroke
                            .key_char
                            .clone()
                            .unwrap_or_else(|| if m.shift { key.to_uppercase() } else { key.to_owned() });
                        type_into(&responder, &typed)
                    }
                    key => Err(ActionError::Unsupported(format!("key \"{key}\" on a touch keyboard"))),
                }
            }
        }
    }

    /// Renders the window's layer tree, its bars included, at the screen's scale. Reads Core
    /// Animation's model, not the screen, so glass and vibrancy are absent.
    pub(super) fn capture_window(&self, window: WindowId) -> Result<Capture, ActionError> {
        let state = self.0.borrow();
        let record = state.record(window)?;
        let ui = record.root.window().ok_or_else(|| not_actionable("the window is not on screen"))?;
        let bounds = ui.bounds();
        let scale = ui.screen().scale();
        let (width, height) = ((bounds.size.width * scale).round() as u32, (bounds.size.height * scale).round() as u32);
        if width == 0 || height == 0 {
            return Err(not_actionable("window has no size"));
        }
        let renderer = UIGraphicsImageRenderer::initWithBounds(UIGraphicsImageRenderer::alloc(), bounds);
        let layer = ui.layer();
        let draw = RcBlock::new(move |cx: NonNull<UIGraphicsImageRendererContext>| {
            // SAFETY: the renderer hands the block a live context for the call.
            layer.renderInContext(&unsafe { cx.as_ref() }.CGContext());
        });
        let png = unsafe { renderer.PNGDataWithActions(RcBlock::as_ptr(&draw)) };
        Ok(Capture { width, height, png: png.to_vec() })
    }
}

/// Inserts `text` through the view's `UIKeyInput`, as the keyboard would.
fn type_into(view: &UIView, text: &str) -> Result<(), ActionError> {
    let takes: bool = unsafe { msg_send![view, respondsToSelector: sel!(insertText:)] };
    if !takes {
        return Err(not_actionable("the focused view takes no text"));
    }
    if !view.isFirstResponder() {
        view.becomeFirstResponder();
    }
    let _: () = unsafe { msg_send![view, insertText: &*NSString::from_str(text)] };
    Ok(())
}

fn delete_backward(view: &UIView) -> Result<(), ActionError> {
    let takes: bool = unsafe { msg_send![view, respondsToSelector: sel!(deleteBackward)] };
    if !takes {
        return Err(not_actionable("the focused view takes no text"));
    }
    let _: () = unsafe { msg_send![view, deleteBackward] };
    Ok(())
}
