//! `overflow_*_scroll()` on UIKit: a `UIScrollView` filling the div's layer view, with a document
//! view holding the div's children at the frames nd lays them out at. The scroll view keeps the
//! OS's own deceleration, bounce and indicators; the document and content size follow the
//! children's extent after each transaction, on the axes that scroll.

use nd_gesture::Axes;
use objc2::MainThreadOnly;
use objc2::rc::Retained;
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::MainThreadMarker;
use objc2_ui_kit::{UIScrollView, UIScrollViewContentInsetAdjustmentBehavior, UIViewAutoresizing};

use crate::look::ViewLook;
use crate::views::NdLayerView;

pub(crate) struct ScrollBox {
    pub scroll: Retained<UIScrollView>,
    pub document: Retained<NdLayerView>,
    axes: std::cell::Cell<Axes>,
}

impl ScrollBox {
    pub fn new(mtm: MainThreadMarker, outer: &NdLayerView, axes: Axes) -> Self {
        let scroll = UIScrollView::initWithFrame(UIScrollView::alloc(mtm), outer.bounds());
        // The window's content already sits inside the safe area.
        scroll.setContentInsetAdjustmentBehavior(UIScrollViewContentInsetAdjustmentBehavior::Never);
        scroll.setAutoresizingMask(UIViewAutoresizing::FlexibleWidth | UIViewAutoresizing::FlexibleHeight);
        let document = NdLayerView::new(mtm, &ViewLook::default());
        scroll.addSubview(&document);
        outer.addSubview(&scroll);
        let this = Self { scroll, document, axes: std::cell::Cell::new(axes) };
        this.set_axes(axes);
        this
    }

    /// A div that starts scrolling after it was created: its children move into the document.
    pub fn adopt(mtm: MainThreadMarker, outer: &NdLayerView, axes: Axes) -> Self {
        let children = outer.subviews();
        let this = Self::new(mtm, outer, axes);
        for child in children.iter() {
            this.document.addSubview(&child);
        }
        this
    }

    /// The div stops scrolling: its children go back under it.
    pub fn dissolve(self, outer: &NdLayerView) {
        for child in self.document.subviews().iter() {
            outer.addSubview(&child);
        }
        self.scroll.removeFromSuperview();
    }

    pub fn set_axes(&self, axes: Axes) {
        self.axes.set(axes);
        self.scroll.setShowsVerticalScrollIndicator(axes.vertical);
        self.scroll.setShowsHorizontalScrollIndicator(axes.horizontal);
        // Bounce on a scrolling axis even when the content fits, as system lists do.
        self.scroll.setAlwaysBounceVertical(axes.vertical);
        self.scroll.setAlwaysBounceHorizontal(axes.horizontal);
    }

    /// Sizes the document to its children's extent, never smaller than the visible area, and
    /// pinned to it on an axis that does not scroll.
    pub fn fit_document(&self) {
        let visible = self.scroll.bounds().size;
        let (mut w, mut h) = (0f64, 0f64);
        for child in self.document.subviews().iter() {
            let f: CGRect = child.frame();
            w = w.max(f.origin.x + f.size.width);
            h = h.max(f.origin.y + f.size.height);
        }
        let axes = self.axes.get();
        let size = CGSize::new(
            if axes.horizontal { w.max(visible.width) } else { visible.width },
            if axes.vertical { h.max(visible.height) } else { visible.height },
        );
        if self.scroll.contentSize() != size {
            self.scroll.setContentSize(size);
        }
        let frame = CGRect::new(CGPoint::ZERO, size);
        if self.document.frame() != frame {
            crate::views::place(&self.document, frame);
        }
    }
}
