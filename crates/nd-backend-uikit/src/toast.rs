//! `toast_overlay()` on UIKit. iOS has no toast, so the overlay draws one, as the AppKit backend
//! does: a Liquid Glass capsule (a system material blur below iOS 26) with the title and an
//! optional plain button, bottom-centre in the node's window above the safe area and any tab
//! bar, rising as it fades in. A tap on the capsule dismisses it; the rest of the window keeps
//! its touches. Queue rules are [`ToastQueue`]'s. VoiceOver announces each toast as it appears.

use std::cell::{Cell, RefCell};
use std::ptr::NonNull;
use std::rc::{Rc, Weak};

use block2::RcBlock;
use nd_components::{TOAST, Toast, ToastChange, ToastOverlayProps, ToastQueue};
use nd_ui::events::Emit;
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject};
use objc2::{MainThreadOnly, Message, msg_send};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{MainThreadMarker, NSString, NSTimer};
use objc2_quartz_core::kCACornerCurveContinuous;
use objc2_ui_kit::{
    NSLineBreakMode, NSObjectUIAccessibility, UIAccessibilityAnnouncementNotification, UIAccessibilityPostNotification,
    UIBlurEffect, UIBlurEffectStyle, UIButton, UIButtonConfiguration, UIControl, UIControlEvents, UIGlassEffect,
    UIGlassEffectStyle, UILabel, UIView, UIViewAutoresizing, UIVisualEffect, UIVisualEffectView, UIWindow,
};

use crate::events::{Wake, defer};

struct Shown {
    /// The capsule's tap target, holding the material.
    view: Retained<UIControl>,
    material: Retained<UIVisualEffectView>,
    label: Retained<UILabel>,
    button: Option<Retained<UIButton>>,
    timer: Option<Retained<NSTimer>>,
}

pub(crate) struct Overlay {
    mtm: MainThreadMarker,
    emit: Emit,
    wake: Wake,
    handle: Retained<UIView>,
    queue: RefCell<ToastQueue>,
    shown: RefCell<Option<Shown>>,
    /// Changes waiting for the node to reach a window.
    waiting: RefCell<Vec<ToastChange>>,
    retrying: Cell<bool>,
    weak: Weak<Overlay>,
}

pub(crate) struct ToastNative(Rc<Overlay>);

impl ToastNative {
    pub fn new(mtm: MainThreadMarker, emit: Emit, wake: Wake, props: &ToastOverlayProps) -> Self {
        let handle = UIView::new(mtm);
        handle.setHidden(true);
        handle.setUserInteractionEnabled(false);
        let overlay = Rc::new_cyclic(|weak| Overlay {
            mtm,
            emit,
            wake,
            handle,
            queue: RefCell::default(),
            shown: RefCell::default(),
            waiting: RefCell::default(),
            retrying: Cell::new(false),
            weak: weak.clone(),
        });
        let this = Self(overlay);
        this.update(props);
        this
    }

    pub fn view(&self) -> &UIView {
        &self.0.handle
    }

    pub fn update(&self, props: &ToastOverlayProps) {
        let changes = self.0.queue.borrow_mut().sync(&props.toasts);
        // Showing waits a turn: never inside the transaction, and the node needs its window.
        self.0.waiting.borrow_mut().extend(changes);
        self.0.flush_later();
    }
}

impl Drop for ToastNative {
    fn drop(&mut self) {
        let changes = self.0.queue.borrow_mut().clear();
        self.0.waiting.borrow_mut().clear();
        self.0.apply(changes);
    }
}

/// Runs `f` once after `seconds`, unless the returned timer is invalidated first.
pub(crate) fn after(seconds: f64, f: impl Fn() + 'static) -> Retained<NSTimer> {
    let block = RcBlock::new(move |_: NonNull<NSTimer>| f());
    unsafe { NSTimer::scheduledTimerWithTimeInterval_repeats_block(seconds, false, &block) }
}

impl Overlay {
    fn flush_later(&self) {
        if self.waiting.borrow().is_empty() || self.retrying.replace(true) {
            return;
        }
        let weak = self.weak.clone();
        defer(move || {
            if let Some(o) = weak.upgrade() {
                o.retrying.set(false);
                o.flush();
            }
        });
    }

    fn flush(&self) {
        if self.handle.window().is_none() {
            // The node is not in a window yet: try again shortly.
            if !self.retrying.replace(true) {
                let weak = self.weak.clone();
                after(0.05, move || {
                    if let Some(o) = weak.upgrade() {
                        o.retrying.set(false);
                        o.flush();
                    }
                });
            }
            return;
        }
        let changes = std::mem::take(&mut *self.waiting.borrow_mut());
        self.apply(changes);
    }

    fn apply(&self, changes: Vec<ToastChange>) {
        let mut reported = false;
        for change in changes {
            match change {
                ToastChange::Show(toast) => self.show(toast),
                ToastChange::Refresh(toast) => self.refresh(toast),
                ToastChange::Hide => self.hide(),
                ToastChange::Dismissed(event) => {
                    self.emit.emit(event);
                    reported = true;
                }
                ToastChange::Action(event) => {
                    self.emit.emit(event);
                    reported = true;
                }
            }
        }
        if reported {
            self.wake.wake();
        }
    }

    fn react(&self, button: bool) {
        let changes = if button { self.queue.borrow_mut().action() } else { self.queue.borrow_mut().clicked() };
        self.apply(changes);
    }

    fn show(&self, toast: Toast) {
        let Some(window) = self.handle.window() else { return };
        let mtm = self.mtm;
        let view = UIControl::new(mtm);
        let weak = self.weak.clone();
        crate::forms::on(&view, UIControlEvents::TouchUpInside, move |_| {
            if let Some(o) = weak.upgrade() {
                o.react(false);
            }
        });
        let effect: Retained<UIVisualEffect> = if crate::glass::has_liquid_glass() {
            let glass = UIGlassEffect::effectWithStyle(UIGlassEffectStyle::Regular, mtm);
            glass.setInteractive(true);
            Retained::into_super(glass)
        } else {
            Retained::into_super(UIBlurEffect::effectWithStyle(UIBlurEffectStyle::SystemMaterial, mtm))
        };
        let material = UIVisualEffectView::initWithEffect(UIVisualEffectView::alloc(mtm), Some(&effect));
        // The capsule takes the touch, not the effect view inside it.
        material.setUserInteractionEnabled(false);
        material.layer().setCornerCurve(unsafe { kCACornerCurveContinuous });
        material.setClipsToBounds(true);
        view.addSubview(&material);
        let label = UILabel::new(mtm);
        label.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        view.addSubview(&label);
        let button = toast.action.as_ref().map(|_| {
            let b = UIButton::buttonWithConfiguration_primaryAction(
                &UIButtonConfiguration::plainButtonConfiguration(mtm),
                None,
            );
            let weak = self.weak.clone();
            crate::forms::on(&b, UIControlEvents::TouchUpInside, move |_| {
                if let Some(o) = weak.upgrade() {
                    o.react(true);
                }
            });
            view.addSubview(&b);
            b
        });
        // Anchored to the bottom edge, so a rotation keeps the toast in place until the next show.
        view.setAutoresizingMask(
            UIViewAutoresizing::FlexibleTopMargin
                | UIViewAutoresizing::FlexibleLeftMargin
                | UIViewAutoresizing::FlexibleRightMargin,
        );
        window.addSubview(&view);
        let timer = toast.timeout.map(|timeout| {
            let weak = self.weak.clone();
            let id = toast.id.clone();
            after(timeout.as_secs_f64(), move || {
                if let Some(o) = weak.upgrade() {
                    let changes = o.queue.borrow_mut().expire(&id);
                    o.apply(changes);
                }
            })
        });
        *self.shown.borrow_mut() = Some(Shown { view: view.clone(), material, label, button, timer });
        self.fill(&toast);
        self.place(&window);
        enter(&view);
        announce(&toast.title);
    }

    fn refresh(&self, toast: Toast) {
        self.fill(&toast);
        if let Some(window) = self.handle.window() {
            self.place(&window);
        }
    }

    /// The shown capsule's title, button label and accessibility.
    fn fill(&self, toast: &Toast) {
        let shown = self.shown.borrow();
        let Some(s) = shown.as_ref() else { return };
        let mtm = self.mtm;
        let title = NSString::from_str(&toast.title);
        s.label.setText(Some(&title));
        if let (Some(b), Some(action)) = (&s.button, &toast.action) {
            let config = UIButtonConfiguration::plainButtonConfiguration(mtm);
            config.setTitle(Some(&NSString::from_str(action)));
            // The capsule's padding frames the button; its own vertical inset would double it.
            config.setContentInsets(objc2_ui_kit::NSDirectionalEdgeInsets {
                top: 0.,
                leading: 6.,
                bottom: 0.,
                trailing: 6.,
            });
            b.setConfiguration(Some(&config));
        }
        // With no button the capsule reads as one element that dismisses on activation; with
        // one, VoiceOver reaches the title and the button separately.
        s.view.setIsAccessibilityElement(s.button.is_none(), mtm);
        s.view.setAccessibilityLabel(Some(&title), mtm);
    }

    /// Sizes the shown toast to its content and places it bottom-centre in `window`, above the
    /// home indicator and any visible tab bar.
    fn place(&self, window: &UIWindow) {
        let shown = self.shown.borrow();
        let Some(s) = shown.as_ref() else { return };
        let f = f64::from;
        let label = s.label.sizeThatFits(CGSize::new(f64::MAX, f64::MAX));
        let button = s.button.as_ref().map(|b| b.sizeThatFits(CGSize::new(f64::MAX, f64::MAX)));
        let trailing = if button.is_some() { f(TOAST.padding_action) } else { f(TOAST.padding_x) };
        let extra = button.map_or(0., |b| f(TOAST.spacing) + b.width);
        let bounds = window.bounds();
        let max = f(TOAST.max_width).min(bounds.size.width - 2. * f(TOAST.padding_x));
        let label_w = label.width.ceil().min((max - f(TOAST.padding_x) - trailing - extra).max(0.));
        let height = label.height.max(button.map_or(0., |b| b.height)).ceil() + 2. * f(TOAST.padding_y);
        let width = f(TOAST.padding_x) + label_w + extra + trailing;
        let floor = (bounds.size.height - f(TOAST.bottom))
            .min(bounds.size.height - window.safeAreaInsets().bottom - f(TOAST.spacing))
            .min(tab_bar_top(window).map_or(f64::MAX, |top| top - f(TOAST.spacing)));
        s.view.setFrame(CGRect::new(
            CGPoint::new(((bounds.size.width - width) / 2.).round(), (floor - height).round()),
            CGSize::new(width, height),
        ));
        let inner = CGRect::new(CGPoint::ZERO, CGSize::new(width, height));
        s.material.setFrame(inner);
        s.material.layer().setCornerRadius(height / 2.);
        s.label.setFrame(CGRect::new(
            CGPoint::new(f(TOAST.padding_x), ((height - label.height) / 2.).round()),
            CGSize::new(label_w, label.height.ceil()),
        ));
        if let (Some(b), Some(size)) = (&s.button, button) {
            b.setFrame(CGRect::new(
                CGPoint::new(width - trailing - size.width, ((height - size.height) / 2.).round()),
                size,
            ));
        }
    }

    fn hide(&self) {
        let Some(shown) = self.shown.borrow_mut().take() else { return };
        if let Some(timer) = &shown.timer {
            timer.invalidate();
        }
        exit(shown.view);
    }
}

/// The top edge of the window's visible tab bar, in window coordinates.
fn tab_bar_top(window: &UIWindow) -> Option<f64> {
    let class = AnyClass::get(c"UITabBar")?;
    let mut stack: Vec<Retained<UIView>> = window.subviews().to_vec();
    while let Some(view) = stack.pop() {
        if view.isHidden() || view.alpha() <= 0. {
            continue;
        }
        let is_bar: bool = unsafe { msg_send![&*view, isKindOfClass: class] };
        if is_bar {
            let frame = view.convertRect_toView(view.bounds(), Some(window));
            if frame.size.height > 0. {
                return Some(frame.origin.y);
            }
            continue;
        }
        stack.extend(view.subviews().to_vec());
    }
    None
}

fn enter(view: &UIControl) {
    if crate::system_colors::reduce_motion() {
        return;
    }
    let end = view.frame().origin;
    view.setAlpha(0.);
    view.setFrame(CGRect::new(CGPoint::new(end.x, end.y + f64::from(TOAST.rise)), view.frame().size));
    let moving = view.retain();
    let animations = RcBlock::new(move || {
        moving.setAlpha(1.);
        moving.setFrame(CGRect::new(end, moving.frame().size));
    });
    UIView::animateWithDuration_animations(TOAST.enter.as_secs_f64(), &animations, MainThreadMarker::from(view));
}

fn exit(view: Retained<UIControl>) {
    view.setUserInteractionEnabled(false);
    if crate::system_colors::reduce_motion() {
        view.removeFromSuperview();
        return;
    }
    let mtm = MainThreadMarker::from(&*view);
    let fading = view.clone();
    let animations = RcBlock::new(move || fading.setAlpha(0.));
    let done = RcBlock::new(move |_| view.removeFromSuperview());
    UIView::animateWithDuration_animations_completion(TOAST.exit.as_secs_f64(), &animations, Some(&done), mtm);
}

/// Asks VoiceOver to read the toast without moving focus to it.
fn announce(text: &str) {
    let text = NSString::from_str(text);
    let text: &AnyObject = &text;
    unsafe { UIAccessibilityPostNotification(UIAccessibilityAnnouncementNotification, Some(text)) };
}
