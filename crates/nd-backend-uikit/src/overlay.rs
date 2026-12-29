//! Overlays as presented view controllers over the window: a popover as a popover from its
//! anchor, adapted in a compact width to a sheet that fits its content, a panel as a sheet with
//! medium and large detents, a cover over the full screen. A swipe or a tap outside asks the app
//! to dismiss (`Dismissed`), as Escape and an outside press do on the Mac; the overlay closes
//! when the app removes it. A popover closes first and then reports it. A tooltip has no touch
//! meaning and shows nothing.

use std::cell::{Cell, RefCell};
use std::ptr::NonNull;
use std::rc::Rc;

use nd_core::Rect;
use nd_ui::OverlayProps;
use nd_ui::events::Emit;
use nd_ui::overlay::{DismissCause, Dismissed, OverlayKind, Placement};
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::{DefinedClass, MainThreadOnly, Message, define_class, msg_send};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{MainThreadMarker, NSArray, NSObject, NSObjectProtocol};
use objc2_ui_kit::{
    UIAdaptivePresentationControllerDelegate, UIModalPresentationStyle, UIPopoverArrowDirection,
    UIPresentationController, UIResponder, UISheetPresentationControllerDetent,
    UISheetPresentationControllerDetentResolutionContext, UITraitCollection, UIView, UIViewController,
};

use crate::events::Wake;
use crate::look::ViewLook;
use crate::views::NdLayerView;

pub struct DelegateIvars {
    emit: Emit,
    wake: Wake,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements and this type does not implement Drop.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = DelegateIvars]
    struct NdOverlayDelegate;

    unsafe impl NSObjectProtocol for NdOverlayDelegate {}

    unsafe impl UIAdaptivePresentationControllerDelegate for NdOverlayDelegate {
        #[unsafe(method(adaptivePresentationStyleForPresentationController:traitCollection:))]
        fn adaptive_style(
            &self,
            _controller: &UIPresentationController,
            _traits: &UITraitCollection,
        ) -> UIModalPresentationStyle {
            UIModalPresentationStyle::None
        }

        #[unsafe(method(presentationControllerShouldDismiss:))]
        fn should_dismiss(&self, _controller: &UIPresentationController) -> bool {
            self.ivars().emit.emit(Dismissed { reason: DismissCause::OutsidePress });
            self.ivars().wake.wake();
            false
        }
    }
);

pub struct ControllerIvars {
    emit: Emit,
    wake: Wake,
    presented: Rc<Cell<bool>>,
    /// Report a dismissal UIKit made itself: a popover has no presentation delegate to ask.
    watch: Cell<bool>,
}

define_class!(
    // SAFETY: UIViewController has no subclassing requirements and this type does not implement
    // Drop.
    #[unsafe(super(UIViewController, UIResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = ControllerIvars]
    struct NdOverlayController;

    impl NdOverlayController {
        #[unsafe(method(viewDidDisappear:))]
        fn view_did_disappear(&self, animated: bool) {
            let _: () = unsafe { msg_send![super(self), viewDidDisappear: animated] };
            let ivars = self.ivars();
            if ivars.watch.get() && ivars.presented.get() && self.presentingViewController().is_none() {
                ivars.presented.set(false);
                ivars.emit.emit(Dismissed { reason: DismissCause::OutsidePress });
                ivars.wake.wake();
            }
        }
    }
);

pub(crate) struct OverlayNative {
    controller: Retained<NdOverlayController>,
    pub content: Retained<NdLayerView>,
    delegate: Retained<NdOverlayDelegate>,
    props: RefCell<OverlayProps>,
    anchor: RefCell<Option<Retained<UIView>>>,
    over: RefCell<Option<Retained<UIViewController>>>,
    presented: Rc<Cell<bool>>,
}

impl OverlayNative {
    pub fn new(mtm: MainThreadMarker, props: &OverlayProps, emit: Emit, wake: Wake) -> Self {
        let content = NdLayerView::new(mtm, &ViewLook::from_style(&props.style));
        let presented = Rc::new(Cell::new(false));
        let controller = NdOverlayController::alloc(mtm).set_ivars(ControllerIvars {
            emit: emit.clone(),
            wake: wake.clone(),
            presented: presented.clone(),
            watch: Cell::new(false),
        });
        let controller: Retained<NdOverlayController> = unsafe { msg_send![super(controller), init] };
        controller.view().expect("a view").addSubview(&content);
        let delegate = NdOverlayDelegate::alloc(mtm).set_ivars(DelegateIvars { emit, wake });
        let delegate: Retained<NdOverlayDelegate> = unsafe { msg_send![super(delegate), init] };
        Self {
            controller,
            content,
            delegate,
            props: RefCell::new(props.clone()),
            anchor: RefCell::new(None),
            over: RefCell::new(None),
            presented,
        }
    }

    pub fn update(&self, props: &OverlayProps) {
        self.content.set_props(&ViewLook::from_style(&props.style));
        *self.props.borrow_mut() = props.clone();
    }

    /// Where the overlay opens from: its parent's view and the controller it presents over.
    pub fn attach(&self, anchor: Option<Retained<UIView>>, over: Option<Retained<UIViewController>>) {
        *self.anchor.borrow_mut() = anchor;
        *self.over.borrow_mut() = over;
    }

    pub fn detach(&self) {
        if self.presented.replace(false) {
            self.controller.dismissViewControllerAnimated_completion(true, None);
        }
        *self.over.borrow_mut() = None;
    }

    /// The size nd laid the content out at, which a popover asks UIKit for.
    pub fn set_size(&self, frame: Rect) {
        let size = CGSize::new(frame.size.width.into(), frame.size.height.into());
        crate::views::place(&self.content, CGRect::new(CGPoint::ZERO, size));
        if self.props.borrow().kind == OverlayKind::Popover {
            self.controller.setPreferredContentSize(size);
        }
    }

    /// Presents the overlay once its content has frames.
    pub fn present(&self) {
        let kind = self.props.borrow().kind;
        if self.presented.get() || kind == OverlayKind::Tooltip {
            return;
        }
        let Some(over) = self.over.borrow().clone() else { return };
        let mtm = MainThreadMarker::from(&*self.controller);
        let c = &self.controller;
        match kind {
            OverlayKind::Popover => {
                c.setModalPresentationStyle(UIModalPresentationStyle::Popover);
                if let Some(popover) = c.popoverPresentationController() {
                    let anchor = self.anchor.borrow().clone();
                    if let Some(anchor) = &anchor {
                        popover.setSourceView(Some(anchor));
                        popover.setSourceRect(anchor.bounds());
                    }
                    popover.setPermittedArrowDirections(match self.props.borrow().placement {
                        Placement::Below => UIPopoverArrowDirection::Up,
                        Placement::Above => UIPopoverArrowDirection::Down,
                        Placement::Leading => UIPopoverArrowDirection::Right,
                        Placement::Trailing => UIPopoverArrowDirection::Left,
                    });
                    let sheet = popover.adaptiveSheetPresentationController();
                    let weak = objc2::rc::Weak::from_retained(&c.retain());
                    let fit = block2::RcBlock::new(
                        move |context: NonNull<ProtocolObject<dyn UISheetPresentationControllerDetentResolutionContext>>| {
                            let height = weak.load().map_or(0., |c| c.preferredContentSize().height);
                            // SAFETY: UIKit passes a live context for the duration of the call.
                            height.min(unsafe { context.as_ref() }.maximumDetentValue())
                        },
                    );
                    let detents = NSArray::from_retained_slice(&[
                        UISheetPresentationControllerDetent::customDetentWithIdentifier_resolver(None, &fit, mtm),
                        UISheetPresentationControllerDetent::largeDetent(mtm),
                    ]);
                    sheet.setDetents(&detents);
                    sheet.setPrefersGrabberVisible(true);
                }
            }
            OverlayKind::Panel => {
                c.setModalPresentationStyle(UIModalPresentationStyle::PageSheet);
                if let Some(sheet) = c.sheetPresentationController() {
                    let detents = NSArray::from_retained_slice(&[
                        UISheetPresentationControllerDetent::mediumDetent(mtm),
                        UISheetPresentationControllerDetent::largeDetent(mtm),
                    ]);
                    sheet.setDetents(&detents);
                    sheet.setPrefersGrabberVisible(true);
                }
            }
            _ => c.setModalPresentationStyle(UIModalPresentationStyle::OverFullScreen),
        }
        // Any presentation delegate on a popover leaves it transparent on iOS 26.5, adapted to a
        // sheet or not; the controller reports its dismissal itself.
        c.ivars().watch.set(kind == OverlayKind::Popover);
        if let Some(presentation) = c.presentationController().filter(|_| kind != OverlayKind::Popover) {
            unsafe { presentation.setDelegate(Some(ProtocolObject::from_ref(&*self.delegate))) };
        }
        over.presentViewController_animated_completion(c, true, None);
        self.presented.set(true);
    }
}
