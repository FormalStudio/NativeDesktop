//! `overflow_*_scroll()` on AppKit: an `NSScrollView` filling the div's layer view, with a flipped
//! document view holding the div's children at the frames nd lays them out at. The scroll view
//! keeps the OS's own momentum, rubber band and scrollers; the document is sized after each
//! transaction to the children's extent, on the axes that scroll.

use nd_gesture::Axes;
use nd_ui::ScrollbarPolicy;
use objc2::rc::Retained;
use objc2_app_kit::{NSAutoresizingMaskOptions, NSScrollView};
use objc2_foundation::{MainThreadMarker, NSEdgeInsets, NSSize};

use crate::look::ViewLook;
use crate::views::NdLayerView;

pub(crate) struct ScrollBox {
    pub scroll: Retained<NSScrollView>,
    pub document: Retained<NdLayerView>,
    axes: Axes,
}

impl ScrollBox {
    pub fn new(mtm: MainThreadMarker, outer: &NdLayerView, axes: Axes, policy: ScrollbarPolicy) -> Self {
        let scroll = NSScrollView::new(mtm);
        scroll.setDrawsBackground(false);
        scroll.setAutomaticallyAdjustsContentInsets(false);
        scroll.setFrame(outer.bounds());
        scroll.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable,
        );
        let document = NdLayerView::new(mtm, &ViewLook::default());
        scroll.setDocumentView(Some(&document));
        outer.addSubview(&scroll);
        let mut this = Self { scroll, document, axes: Axes::NONE };
        this.set_axes(axes, policy);
        this
    }

    /// A div that starts scrolling after it was created: its children move into the document.
    pub fn adopt(mtm: MainThreadMarker, outer: &NdLayerView, axes: Axes, policy: ScrollbarPolicy) -> Self {
        let children = outer.subviews();
        let this = Self::new(mtm, outer, axes, policy);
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

    pub fn set_axes(&mut self, axes: Axes, policy: ScrollbarPolicy) {
        self.axes = axes;
        let show = policy == ScrollbarPolicy::Automatic;
        self.scroll.setHasVerticalScroller(show && axes.vertical);
        self.scroll.setHasHorizontalScroller(show && axes.horizontal);
        self.scroll.setHorizontalScrollElasticity(if axes.horizontal {
            objc2_app_kit::NSScrollElasticity::Automatic
        } else {
            objc2_app_kit::NSScrollElasticity::None
        });
        self.scroll.setVerticalScrollElasticity(if axes.vertical {
            objc2_app_kit::NSScrollElasticity::Automatic
        } else {
            objc2_app_kit::NSScrollElasticity::None
        });
    }

    /// Sizes the document to its children's extent, never smaller than the visible area, and
    /// pinned to it on an axis that does not scroll.
    pub fn fit_document(&self) {
        // A vertical scroller under the window's bars or a bar floating over the pane's foot
        // starts and ends clear of them, and scrolls under them.
        if self.axes.vertical {
            let safe = self.scroll.safeAreaInsets();
            let insets = NSEdgeInsets { top: safe.top.max(0.), left: 0., bottom: safe.bottom.max(0.), right: 0. };
            let current = self.scroll.contentInsets();
            if (current.top - insets.top).abs() > 0.25 || (current.bottom - insets.bottom).abs() > 0.25 {
                self.scroll.setContentInsets(insets);
            }
        }
        let visible = self.scroll.contentSize();
        let (mut w, mut h) = (0f64, 0f64);
        for child in self.document.subviews().iter() {
            let f = child.frame();
            w = w.max(f.origin.x + f.size.width);
            h = h.max(f.origin.y + f.size.height);
        }
        let size = NSSize::new(
            if self.axes.horizontal { w.max(visible.width) } else { visible.width },
            if self.axes.vertical {
                let insets = self.scroll.contentInsets();
                h.max(visible.height - insets.top - insets.bottom)
            } else {
                visible.height
            },
        );
        if self.document.frame().size != size {
            self.document.setFrameSize(size);
        }
    }
}
