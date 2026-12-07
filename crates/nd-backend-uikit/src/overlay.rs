//! Overlays as presented view controllers over the window: a popover as a popover from its
//! anchor (kept a popover on iPhone, not adapted to a sheet), a panel as a sheet with medium
//! and large detents, a cover over the full screen. A swipe or a tap outside asks the app to
//! dismiss (`Dismissed`), as Escape and an outside press do on the Mac; the overlay closes
//! when the app removes it. A tooltip has no touch meaning and shows nothing.

use std::cell::{Cell, RefCell};

use nd_core::Rect;
use nd_ui::OverlayProps;
use nd_ui::events::Emit;
use nd_ui::overlay::{DismissCause, Dismissed, OverlayKind, Placement};
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::{DefinedClass, MainThreadOnly, define_class, msg_send};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{MainThreadMarker, NSArray, NSObject, NSObjectProtocol};
use objc2_ui_kit::{
    UIAdaptivePresentationControllerDelegate, UIModalPresentationStyle, UIPopoverArrowDirection,
    UIPopoverPresentationControllerDelegate, UIPresentationController, UISheetPresentationControllerDetent,
    UITraitCollection, UIView, UIViewController,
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

    unsafe impl UIPopoverPresentationControllerDelegate for NdOverlayDelegate {}
);

pub(crate) struct OverlayNative {
    controller: Retained<UIViewController>,
    pub content: Retained<NdLayerView>,
    delegate: Retained<NdOverlayDelegate>,
    props: RefCell<OverlayProps>,
    anchor: RefCell<Option<Retained<UIView>>>,
    over: RefCell<Option<Retained<UIViewController>>>,
    presented: Cell<bool>,
}

impl OverlayNative {
    pub fn new(mtm: MainThreadMarker, props: &OverlayProps, emit: Emit, wake: Wake) -> Self {
        let content = NdLayerView::new(mtm, &ViewLook::from_style(&props.style));
        let controller = UIViewController::new(mtm);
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
            presented: Cell::new(false),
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
                    unsafe { popover.setDelegate(Some(ProtocolObject::from_ref(&*self.delegate))) };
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
        if let Some(presentation) = c.presentationController() {
            unsafe { presentation.setDelegate(Some(ProtocolObject::from_ref(&*self.delegate))) };
        }
        over.presentViewController_animated_completion(c, true, None);
        self.presented.set(true);
    }
}
