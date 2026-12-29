//! A switch, slider, stepper, select, date picker, colour well or progress bar with a
//! `.label(..)`: the label in body text at the leading edge and the control after it, as a
//! settings row lays them out (a slider or progress bar takes the width left, the others sit at
//! the trailing edge). In a `form_row` the row's cell shows the label and holds the control
//! itself as its accessory.

use std::cell::Cell;

use nd_core::Size;
use nd_ui::backend::Props;
use nd_ui::prelude::{Hsla, SharedString};
use nd_ui::semantics::Probe;
use objc2::rc::Retained;
use objc2::{DefinedClass, MainThreadOnly, Message, define_class, msg_send};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{MainThreadMarker, NSString};
use objc2_ui_kit::{
    NSObjectUIAccessibility, UIColor, UIContentSizeCategoryAdjusting, UIFont, UIFontTextStyleBody, UILabel,
    UIResponder, UIView,
};

use super::FormControl;

/// Between the label and the control.
const GAP: f64 = 12.;

pub struct LabeledIvars {
    label: Retained<UILabel>,
    control: Retained<UIView>,
    /// The control takes the width the label leaves.
    fill: bool,
}

define_class!(
    // SAFETY: UIView has no subclassing requirements beyond calling super in the override below,
    // and this type does not implement Drop.
    #[unsafe(super(UIView, UIResponder))]
    #[thread_kind = MainThreadOnly]
    #[ivars = LabeledIvars]
    pub struct NdLabeledView;

    impl NdLabeledView {
        #[unsafe(method(layoutSubviews))]
        fn layout_subviews(&self) {
            let _: () = unsafe { msg_send![super(self), layoutSubviews] };
            self.place();
        }

        #[unsafe(method(sizeThatFits:))]
        fn size_that_fits(&self, _size: CGSize) -> CGSize {
            self.natural()
        }
    }
);

impl NdLabeledView {
    fn new(mtm: MainThreadMarker, control: &UIView, fill: bool) -> Retained<Self> {
        let label = UILabel::new(mtm);
        label.setAdjustsFontForContentSizeCategory(true);
        unsafe {
            label.setFont(Some(&UIFont::preferredFontForTextStyle(UIFontTextStyleBody)));
            label.setTextColor(Some(&UIColor::labelColor()));
        }
        // The control carries the label as its accessibility label; the text is not a stop.
        label.setIsAccessibilityElement(false, mtm);
        let this = Self::alloc(mtm).set_ivars(LabeledIvars { label, control: control.retain(), fill });
        let this: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: CGRect::ZERO] };
        this.addSubview(&this.ivars().label);
        this.addSubview(control);
        this
    }

    fn label_size(&self) -> CGSize {
        let label = &self.ivars().label;
        if label.isHidden() {
            return CGSize::new(0., 0.);
        }
        label.sizeThatFits(CGSize::new(f64::MAX, f64::MAX))
    }

    fn control_size(&self) -> CGSize {
        let control = &self.ivars().control;
        let fits = control.sizeThatFits(CGSize::new(f64::MAX, f64::MAX));
        if fits.width > 0. && fits.width < 1e5 {
            return fits;
        }
        // A compact date picker answers `sizeThatFits:` with all the width offered; Auto Layout
        // knows its size.
        control.systemLayoutSizeFittingSize(unsafe { objc2_ui_kit::UILayoutFittingCompressedSize })
    }

    /// The label, the gap and the control side by side.
    fn natural(&self) -> CGSize {
        let (label, control) = (self.label_size(), self.control_size());
        let lead = if label.width > 0. { label.width.ceil() + GAP } else { 0. };
        CGSize::new((lead + control.width).ceil(), label.height.max(control.height).ceil())
    }

    fn place(&self) {
        let bounds = self.bounds().size;
        let (label, control) = (self.label_size(), self.control_size());
        let lead = if label.width > 0. { label.width.ceil() + GAP } else { 0. };
        let mid = |h: f64| ((bounds.height - h) / 2.).round();
        self.ivars().label.setFrame(CGRect::new(CGPoint::new(0., mid(label.height)), label));
        let width = if self.ivars().fill { (bounds.width - lead).max(0.) } else { control.width };
        let x = if self.ivars().fill { lead } else { (bounds.width - width).max(lead) };
        self.ivars()
            .control
            .setFrame(CGRect::new(CGPoint::new(x, mid(control.height)), CGSize::new(width, control.height)));
    }
}

pub(crate) struct Labeled {
    view: Retained<NdLabeledView>,
    inner: Box<dyn FormControl>,
    label_of: fn(&Props) -> Option<SharedString>,
    in_row: Cell<bool>,
}

impl Labeled {
    /// `inner` under the label `label_of` reads from its props, which must name one.
    pub fn new(
        mtm: MainThreadMarker,
        inner: Box<dyn FormControl>,
        props: &Props,
        label_of: fn(&Props) -> Option<SharedString>,
        fill: bool,
    ) -> Self {
        let view = NdLabeledView::new(mtm, inner.view(), fill);
        let this = Self { view, inner, label_of, in_row: Cell::new(false) };
        this.set_text(props);
        this
    }

    fn set_text(&self, props: &Props) {
        let text = (self.label_of)(props).unwrap_or_default();
        self.view.ivars().label.setText(Some(&NSString::from_str(&text)));
        self.view.setNeedsLayout();
    }
}

impl FormControl for Labeled {
    fn view(&self) -> &UIView {
        &self.view
    }

    fn focus_view(&self) -> &UIView {
        self.inner.focus_view()
    }

    fn update(&mut self, old: &Props, new: &Props) -> bool {
        if !self.inner.update(old, new) {
            return false;
        }
        self.set_text(new);
        true
    }

    fn measure(&self, _width: Option<f32>) -> Size {
        let natural = self.view.natural();
        Size { width: natural.width as f32, height: natural.height as f32 }
    }

    fn probe(&self, probe: &mut Probe) {
        self.inner.probe(probe);
    }

    fn set_accent(&self, accent: Option<Hsla>) {
        self.inner.set_accent(accent);
    }

    fn set_font_family(&self, family: Option<&str>) {
        let label = &self.view.ivars().label;
        let body = UIFont::preferredFontForTextStyle(unsafe { UIFontTextStyleBody });
        let size = unsafe { body.pointSize() };
        let font = family.and_then(|f| crate::rich::family_font(f, size, 400., false)).unwrap_or(body);
        unsafe { label.setFont(Some(&font)) };
        self.inner.set_font_family(family);
    }

    fn appearance_changed(&self) {
        self.inner.appearance_changed();
    }

    fn focused(&self) {
        self.inner.focused();
    }

    fn in_row(&self, in_row: bool) {
        if self.in_row.replace(in_row) != in_row {
            self.view.ivars().label.setHidden(in_row);
            if !in_row {
                self.view.addSubview(self.inner.view());
            }
            self.view.setNeedsLayout();
        }
    }

    /// The control alone: the cell lays out a system control as its own accessory.
    fn row_view(&self) -> &UIView {
        self.inner.view()
    }
}
