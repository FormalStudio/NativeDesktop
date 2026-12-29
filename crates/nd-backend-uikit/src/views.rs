//! The primitive views behind retained nodes: [`NdRootView`] (a window's content root),
//! [`NdLayerView`] (`div`) and [`NdTextView`] (`text`). UIKit's origin is the top left, so
//! frames from `nd-ui` apply unchanged.

use std::cell::{Cell, OnceCell, RefCell};
use std::rc::Rc;

use nd_core::Size;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{DefinedClass, MainThreadOnly, define_class, msg_send};
use objc2_core_foundation::{CGAffineTransform, CGPoint, CGRect, CGSize};
use objc2_core_graphics::CGMutablePath;
use objc2_foundation::{MainThreadMarker, NSAttributedString, NSDictionary, NSSet, NSString};
use objc2_quartz_core::{CALayer, CAShapeLayer, CATransaction};
use objc2_ui_kit::{
    NSAttributedStringNSExtendedStringDrawing, NSFontAttributeName, NSForegroundColorAttributeName,
    NSStringDrawingOptions, UIAccessibilityTraitStaticText, UIAccessibilityTraits, UIColor, UIEdgeInsets, UIEvent,
    UIFont, UIResponder, UIScrollView, UIScrollViewKeyboardDismissMode, UITouch, UITraitCollection, UITraitEnvironment, UIView,
};

use crate::look::{Color, TextLook, ViewLook};

pub(crate) type LayoutHook = Rc<dyn Fn(Size)>;

/// How far a touch may move, in points, before it is a drag and its `.active` pose lets go.
const PRESS_SLOP: f64 = 10.;

#[derive(Default)]
pub struct RootIvars {
    on_layout: RefCell<Option<LayoutHook>>,
    content: OnceCell<Retained<NdLayerView>>,
    /// The scroll view the window's content is, which spans the window under its bars.
    scroller: RefCell<Option<Retained<UIScrollView>>>,
}

define_class!(
    // SAFETY: UIView has no subclassing requirements beyond calling super in the overrides
    // below, and this type does not implement Drop.
    #[unsafe(super(UIView, UIResponder))]
    #[thread_kind = MainThreadOnly]
    #[ivars = RootIvars]
    pub struct NdRootView;

    impl NdRootView {
        // UIKit runs this in the layout pass before the Core Animation commit, on a rotation, a
        // safe area change and the keyboard's guide moving alike. Laying out here is what makes
        // the presented frame the frame laid out.
        #[unsafe(method(layoutSubviews))]
        fn layout_subviews(&self) {
            let _: () = unsafe { msg_send![super(self), layoutSubviews] };
            let safe = self.safe_rect();
            let content = self.content();
            if content.frame() != safe {
                place(content, safe);
            }
            let hook = self.ivars().on_layout.borrow().clone();
            if let Some(hook) = hook {
                hook(Size { width: safe.size.width as f32, height: safe.size.height as f32 });
            }
        }
    }
);

impl NdRootView {
    pub(crate) fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(RootIvars::default());
        let this: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: CGRect::ZERO] };
        this.setBackgroundColor(Some(&UIColor::systemBackgroundColor()));
        let content = NdLayerView::new(mtm, &ViewLook::default());
        this.addSubview(&content);
        let _ = this.ivars().content.set(content);
        this
    }

    /// The view the window's root node is: inside the safe area and above the keyboard, so app
    /// content never sits under the bars, the home indicator or the keyboard. Content that is
    /// one scroll view spans the bars too, and the scroll view insets its content by them.
    pub(crate) fn content(&self) -> &NdLayerView {
        self.ivars().content.get().expect("content view")
    }

    pub(crate) fn scroller(&self) -> Option<Retained<UIScrollView>> {
        self.ivars().scroller.borrow().clone()
    }

    pub(crate) fn set_scroller(&self, scroller: Option<Retained<UIScrollView>>) {
        // A screen's scroll view drags the keyboard away with it, as the system's apps do.
        if let Some(scroller) = &scroller {
            scroller.setKeyboardDismissMode(UIScrollViewKeyboardDismissMode::Interactive);
        }
        *self.ivars().scroller.borrow_mut() = scroller;
        self.setNeedsLayout();
    }

    /// The bounds inset by the safe area, cut at the top of the keyboard's layout guide.
    fn safe_rect(&self) -> CGRect {
        let bounds = self.bounds();
        let mut insets = self.safeAreaInsets();
        let mut keyboard = self.keyboardLayoutGuide().layoutFrame().origin.y;
        if self.ivars().scroller.borrow().is_some() {
            // The hidden keyboard's guide is the bottom safe area, which the scroll view clears.
            if keyboard >= bounds.size.height - insets.bottom {
                keyboard = bounds.size.height;
            }
            insets = UIEdgeInsets { top: 0., left: 0., bottom: 0., right: 0. };
        }
        let top = insets.top;
        let bottom = (bounds.size.height - insets.bottom).min(keyboard).max(top);
        CGRect::new(
            CGPoint::new(insets.left, top),
            CGSize::new((bounds.size.width - insets.left - insets.right).max(0.), bottom - top),
        )
    }

    pub(crate) fn set_layout_hook(&self, hook: Option<LayoutHook>) {
        *self.ivars().on_layout.borrow_mut() = hook;
        self.setNeedsLayout();
    }
}

pub struct LayerIvars {
    props: RefCell<ViewLook>,
    /// Multiplies the corner radius: the theme's radius scale at this node.
    radius_scale: Cell<f32>,
    /// Painted when the style sets no background: the system background, under a subtree
    /// scope that flips the appearance, so text inside reads on it.
    surface: Cell<Option<Color>>,
    /// The node's gesture recognizers and where they report.
    gestures: RefCell<Option<crate::gestures::Recognizers>>,
    /// Presses are reported here (`.active`).
    press_emit: RefCell<Option<(nd_ui::events::Emit, crate::events::Wake)>>,
    /// Where a held press went down, in the view, until it comes up or turns into a drag.
    press_at: Cell<Option<CGPoint>>,
    /// The long-press menu of a node whose scope asks for one.
    menu: RefCell<Option<crate::services::MenuHost>>,
    /// The border of a shape Core Animation cannot round (corners of different radii), drawn
    /// along the mask that cuts the layer to it.
    outline: RefCell<Option<Retained<CAShapeLayer>>>,
    /// Casts the shadow of a view whose layer clips, which would cut its own shadow away: a
    /// layer under it in the superview's layer, holding its frame, transform and opacity.
    caster: RefCell<Option<Retained<CALayer>>>,
}

impl Default for LayerIvars {
    fn default() -> Self {
        Self {
            props: RefCell::default(),
            radius_scale: Cell::new(1.),
            surface: Cell::new(None),
            gestures: RefCell::new(None),
            press_emit: RefCell::new(None),
            press_at: Cell::new(None),
            menu: RefCell::new(None),
            outline: RefCell::new(None),
            caster: RefCell::new(None),
        }
    }
}

define_class!(
    // SAFETY: as for NdRootView.
    #[unsafe(super(UIView, UIResponder))]
    #[thread_kind = MainThreadOnly]
    #[ivars = LayerIvars]
    pub struct NdLayerView;

    impl NdLayerView {
        #[unsafe(method(hitTest:withEvent:))]
        fn hit_test(&self, point: CGPoint, event: Option<&UIEvent>) -> *mut UIView {
            if self.ivars().props.borrow().inert {
                return std::ptr::null_mut();
            }
            unsafe { msg_send![super(self), hitTest: point, withEvent: event] }
        }

        // A corner radius is clamped to the size and a mask follows it, so a new size draws the
        // layer again.
        #[unsafe(method(layoutSubviews))]
        fn layout_subviews(&self) {
            let _: () = unsafe { msg_send![super(self), layoutSubviews] };
            self.refresh();
        }

        // Layer colours are CGColors, resolved once: a light/dark switch resolves them again.
        #[unsafe(method(traitCollectionDidChange:))]
        fn trait_collection_did_change(&self, previous: Option<&UITraitCollection>) {
            let _: () = unsafe { msg_send![super(self), traitCollectionDidChange: previous] };
            self.refresh();
        }

        #[unsafe(method(didMoveToSuperview))]
        fn did_move_to_superview(&self) {
            let _: () = unsafe { msg_send![super(self), didMoveToSuperview] };
            self.place_caster();
        }

        #[unsafe(method(touchesBegan:withEvent:))]
        fn touches_began(&self, touches: &NSSet<UITouch>, event: Option<&UIEvent>) {
            if let Some(touch) = touches.anyObject() {
                self.press(Some(touch.locationInView(Some(self))));
            }
            let _: () = unsafe { msg_send![super(self), touchesBegan: touches, withEvent: event] };
        }

        #[unsafe(method(touchesMoved:withEvent:))]
        fn touches_moved(&self, touches: &NSSet<UITouch>, event: Option<&UIEvent>) {
            if let (Some(at), Some(touch)) = (self.ivars().press_at.get(), touches.anyObject()) {
                let to = touch.locationInView(Some(self));
                if (to.x - at.x).hypot(to.y - at.y) > PRESS_SLOP {
                    self.press(None);
                }
            }
            let _: () = unsafe { msg_send![super(self), touchesMoved: touches, withEvent: event] };
        }

        #[unsafe(method(touchesEnded:withEvent:))]
        fn touches_ended(&self, touches: &NSSet<UITouch>, event: Option<&UIEvent>) {
            self.press(None);
            let _: () = unsafe { msg_send![super(self), touchesEnded: touches, withEvent: event] };
        }

        #[unsafe(method(touchesCancelled:withEvent:))]
        fn touches_cancelled(&self, touches: &NSSet<UITouch>, event: Option<&UIEvent>) {
            self.press(None);
            let _: () = unsafe { msg_send![super(self), touchesCancelled: touches, withEvent: event] };
        }
    }
);

impl NdLayerView {
    pub(crate) fn new(mtm: MainThreadMarker, props: &ViewLook) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(LayerIvars::default());
        let this: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: CGRect::ZERO] };
        this.set_props(props);
        this
    }

    pub(crate) fn look(&self) -> ViewLook {
        let mut look = self.ivars().props.borrow().clone();
        look.background = look.background.or(self.ivars().surface.get());
        look
    }

    pub(crate) fn set_surface(&self, surface: Option<Color>) {
        if self.ivars().surface.replace(surface) != surface {
            self.refresh();
        }
    }

    pub(crate) fn set_radius_scale(&self, scale: f32) {
        if self.ivars().radius_scale.replace(scale) != scale {
            self.refresh();
        }
    }

    /// Delivers a tap at `at` (root content coordinates) through the node's recognizers.
    pub(crate) fn tap(&self, at: nd_core::Point, count: u32) -> bool {
        self.ivars().gestures.borrow().as_ref().is_some_and(|g| g.tap(at, count))
    }

    /// The gestures this view's node listens for; `None` when it listens for none.
    pub(crate) fn set_gestures(&self, host: Option<crate::gestures::GestureHost>) {
        let old = self.ivars().gestures.borrow_mut().take();
        if let Some(old) = old {
            old.detach(self);
        }
        *self.ivars().gestures.borrow_mut() = host.map(|h| crate::gestures::Recognizers::attach(self, h));
    }

    /// A long press on the view asks the node for its menu (`ContextMenuRequested`) and shows
    /// what the app answers as the system's context menu; `None` takes it away.
    pub(crate) fn set_menu(&self, emit: Option<nd_ui::events::Emit>) {
        let old = self.ivars().menu.borrow_mut().take();
        if let Some(old) = old {
            old.detach(self);
        }
        *self.ivars().menu.borrow_mut() = emit.map(|emit| crate::services::MenuHost::attach(self, emit));
    }

    /// Reports presses through `emit` (`.active`); `None` stops.
    pub(crate) fn set_press_target(&self, target: Option<(nd_ui::events::Emit, crate::events::Wake)>) {
        if target.is_none() {
            self.press(None);
        }
        *self.ivars().press_emit.borrow_mut() = target;
    }

    /// The `.active` pose a finger down at `at` gives, or its end; automation holds it too.
    pub(crate) fn press(&self, at: Option<CGPoint>) {
        let ivars = self.ivars();
        let Some((emit, wake)) = ivars.press_emit.borrow().clone() else { return };
        if ivars.press_at.replace(at).is_some() == at.is_some() {
            return;
        }
        emit.emit(nd_ui::PressChanged { pressed: at.is_some() });
        wake.wake();
    }

    pub(crate) fn set_props(&self, props: &ViewLook) {
        if self.isHidden() != props.hidden {
            self.setHidden(props.hidden);
        }
        if self.ivars().props.borrow().inert != props.inert {
            let _: () = unsafe { msg_send![self, setAccessibilityElementsHidden: props.inert] };
        }
        let moved = self.ivars().props.borrow().transform != props.transform;
        *self.ivars().props.borrow_mut() = props.clone();
        self.setAlpha(props.opacity.into());
        if moved {
            let t = props.transform;
            let s = f64::from(t.scale);
            // A view's transform applies about its centre, where nd scales.
            self.setTransform(CGAffineTransform {
                a: s,
                b: 0.,
                c: 0.,
                d: s,
                tx: f64::from(t.offset.0),
                ty: f64::from(t.offset.1),
            });
        }
        self.refresh();
    }

    /// Applies the look to the layer, resolving its colours under the view's traits.
    fn refresh(&self) {
        let look = self.look();
        let layer = self.layer();
        let traits = self.traitCollection();
        self.setBackgroundColor(look.background.map(Color::ui_color).as_deref());
        let size = self.bounds().size;
        let scale = self.ivars().radius_scale.get();
        // `rounded_full()` asks for an unbounded radius; Core Animation draws a layer with one
        // past half its size as nothing.
        let radii = look.corner_radii.map(|r| f64::from(r * scale).min(size.width.min(size.height) / 2.).max(0.));
        let radius = radii.iter().copied().fold(0., f64::max);
        let masked = !radii.iter().all(|r| *r == 0. || *r == radius);
        layer.setMasksToBounds(look.clips);
        let border = look.border.map(|(width, color)| (f64::from(width), color.cg(&traits)));
        let shadow = look.shadow.map(|shadow| {
            let spread = f64::from(shadow.spread);
            let path = CGMutablePath::new();
            let rect = CGRect::new(
                CGPoint::new(-spread, -spread),
                CGSize::new(size.width + 2. * spread, size.height + 2. * spread),
            );
            rounded(&path, rect, radii.map(|r| if r > 0. { r + spread } else { r }));
            (shadow, path)
        });
        if look.clips || masked {
            shade(&layer, None, &traits);
            self.cast(shadow, size, radii);
        } else {
            shade(&layer, shadow.as_ref(), &traits);
            self.cast(None, size, radii);
        }
        if !masked {
            layer.setCornerRadius(radius);
            layer.setMaskedCorners(corner_mask(radii));
            unsafe { layer.setMask(None) };
            self.set_outline(None, &layer);
            match &border {
                Some((width, color)) => {
                    layer.setBorderWidth(*width);
                    layer.setBorderColor(Some(color));
                }
                None => layer.setBorderWidth(0.),
            }
        } else {
            layer.setCornerRadius(0.);
            layer.setBorderWidth(0.);
            let bounds = CGRect::new(CGPoint::ZERO, size);
            let path = CGMutablePath::new();
            rounded(&path, bounds, radii);
            let mask = CAShapeLayer::new();
            mask.setFrame(bounds);
            mask.setPath(Some(&path));
            // SAFETY: the mask is a fresh layer used by no other layer.
            unsafe { layer.setMask(Some(&mask)) };
            self.set_outline(border.map(|(width, color)| (width, color, bounds, radii)), &layer);
        }
    }

    /// Draws `border` as a stroke inside the shape the mask cuts; `None` takes it away.
    fn set_outline(
        &self,
        border: Option<(f64, Retained<objc2_core_graphics::CGColor>, CGRect, [f64; 4])>,
        layer: &CALayer,
    ) {
        let Some((width, color, bounds, radii)) = border else {
            if let Some(outline) = self.ivars().outline.borrow_mut().take() {
                outline.removeFromSuperlayer();
            }
            return;
        };
        let outline = self.ivars().outline.borrow_mut().get_or_insert_with(CAShapeLayer::new).clone();
        // The stroke is centred on its path: inset by half the width, it lies inside the mask.
        let half = width / 2.;
        let inner = CGRect::new(
            CGPoint::new(half, half),
            CGSize::new((bounds.size.width - width).max(0.), (bounds.size.height - width).max(0.)),
        );
        let path = CGMutablePath::new();
        rounded(&path, inner, radii.map(|r| (r - half).max(0.)));
        outline.setFrame(bounds);
        outline.setPath(Some(&path));
        outline.setFillColor(None);
        outline.setStrokeColor(Some(&color));
        outline.setLineWidth(width);
        if outline.superlayer().is_none() {
            layer.addSublayer(&outline);
        }
    }

    /// Casts `shadow` from the caster under the view; `None` takes the caster away. The caster
    /// is cut out where the view is, so nothing of it shows through a translucent view.
    fn cast(
        &self,
        shadow: Option<(crate::look::Shadow, objc2_core_foundation::CFRetained<CGMutablePath>)>,
        size: CGSize,
        radii: [f64; 4],
    ) {
        let Some(shadow) = shadow else {
            if let Some(caster) = self.ivars().caster.borrow_mut().take() {
                caster.removeFromSuperlayer();
            }
            return;
        };
        let caster = self.ivars().caster.borrow_mut().get_or_insert_with(CALayer::new).clone();
        shade(&caster, Some(&shadow), &self.traitCollection());
        let look = shadow.0;
        let reach = f64::from(look.blur + look.spread.abs() + look.offset.0.abs().max(look.offset.1.abs())) * 2.;
        let cut = CGMutablePath::new();
        let around =
            CGRect::new(CGPoint::new(-reach, -reach), CGSize::new(size.width + 2. * reach, size.height + 2. * reach));
        // SAFETY: a null transform adds the rect as given.
        unsafe { CGMutablePath::add_rect(Some(&cut), std::ptr::null(), around) };
        rounded(&cut, CGRect::new(CGPoint::ZERO, size), radii);
        let mask = CAShapeLayer::new();
        mask.setPath(Some(&cut));
        // SAFETY: a constant Core Animation exports.
        mask.setFillRule(unsafe { objc2_quartz_core::kCAFillRuleEvenOdd });
        // SAFETY: the mask is a fresh layer used by no other layer.
        unsafe { caster.setMask(Some(&mask)) };
        self.place_caster();
    }

    /// Puts the caster under the view, on its geometry, transform and opacity, with animation
    /// off: Core Animation would otherwise ease every change behind the view.
    fn place_caster(&self) {
        let Some(caster) = self.ivars().caster.borrow().clone() else { return };
        let layer = self.layer();
        let Some(parent) = self.superview().map(|s| s.layer()) else {
            caster.removeFromSuperlayer();
            return;
        };
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        caster.setBounds(layer.bounds());
        caster.setAnchorPoint(layer.anchorPoint());
        caster.setPosition(layer.position());
        caster.setAffineTransform(layer.affineTransform());
        caster.setOpacity(layer.opacity());
        caster.setHidden(layer.isHidden());
        if caster.superlayer().is_none_or(|s| !std::ptr::eq(&*s, &*parent)) {
            caster.removeFromSuperlayer();
            parent.insertSublayer_below(&caster, Some(&layer));
        }
        CATransaction::commit();
    }
}

/// Casts `shadow` (its look and the shape it falls from) from `layer`, or none.
fn shade(
    layer: &CALayer,
    shadow: Option<&(crate::look::Shadow, objc2_core_foundation::CFRetained<CGMutablePath>)>,
    traits: &UITraitCollection,
) {
    let Some((shadow, path)) = shadow else {
        layer.setShadowOpacity(0.);
        layer.setShadowPath(None);
        return;
    };
    layer.setShadowColor(Some(&shadow.color.cg(traits)));
    layer.setShadowOpacity(1.);
    // A CSS blur radius is twice the standard deviation of its blur; Core Animation's radius is
    // about the deviation.
    layer.setShadowRadius(f64::from(shadow.blur) / 2.);
    layer.setShadowOffset(CGSize::new(f64::from(shadow.offset.0), f64::from(shadow.offset.1)));
    layer.setShadowPath(Some(path));
}

/// The corners with a radius, all four when none has one (so a later radius rounds them all).
fn corner_mask(radii: [f64; 4]) -> objc2_quartz_core::CACornerMask {
    use objc2_quartz_core::CACornerMask;
    // A UIView's layer has its y axis pointing down, so min Y is the top.
    let corners = [
        CACornerMask::LayerMinXMinYCorner,
        CACornerMask::LayerMaxXMinYCorner,
        CACornerMask::LayerMaxXMaxYCorner,
        CACornerMask::LayerMinXMaxYCorner,
    ];
    let mask = radii.iter().zip(corners).filter(|(r, _)| **r > 0.).fold(CACornerMask::empty(), |m, (_, c)| m | c);
    if mask.is_empty() { corners.into_iter().fold(CACornerMask::empty(), |m, c| m | c) } else { mask }
}

/// A rectangle with each corner rounded by its own radius, clockwise from the top left.
pub(crate) fn rounded(path: &CGMutablePath, r: CGRect, radii: [f64; 4]) {
    let (x0, y0) = (r.origin.x, r.origin.y);
    let (x1, y1) = (x0 + r.size.width, y0 + r.size.height);
    let max = r.size.width.min(r.size.height) / 2.;
    let [tl, tr, br, bl] = radii.map(|v| v.min(max).max(0.));
    let m = std::ptr::null();
    unsafe {
        CGMutablePath::move_to_point(Some(path), m, x0 + tl, y0);
        CGMutablePath::add_arc_to_point(Some(path), m, x1, y0, x1, y0 + tr, tr);
        CGMutablePath::add_arc_to_point(Some(path), m, x1, y1, x1 - br, y1, br);
        CGMutablePath::add_arc_to_point(Some(path), m, x0, y1, x0, y1 - bl, bl);
        CGMutablePath::add_arc_to_point(Some(path), m, x0, y0, x0 + tl, y0, tl);
    }
    CGMutablePath::close_subpath(Some(path));
}

#[derive(Default)]
pub struct TextIvars {
    props: RefCell<Option<TextLook>>,
    /// The family the theme sets text in, in place of the system font.
    family: RefCell<Option<String>>,
    /// Where a tap on a link run is reported, when the text has links.
    links: RefCell<Option<(nd_ui::events::Emit, crate::events::Wake)>>,
}

define_class!(
    // SAFETY: as for NdRootView.
    #[unsafe(super(UIView, UIResponder))]
    #[thread_kind = MainThreadOnly]
    #[ivars = TextIvars]
    pub struct NdTextView;

    impl NdTextView {
        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: CGRect) {
            let Some(props) = self.ivars().props.borrow().clone() else { return };
            let text = attributed(&props, self.family().as_deref());
            match props.clamp {
                Some(clamp) => {
                    let laid = crate::rich::lay_out(&text, self.bounds().size.width, Some(clamp));
                    let glyphs = laid.layout.glyphRangeForTextContainer(&laid.container);
                    laid.layout.drawBackgroundForGlyphRange_atPoint(glyphs, CGPoint::ZERO);
                    laid.layout.drawGlyphsForGlyphRange_atPoint(glyphs, CGPoint::ZERO);
                }
                None => text.drawWithRect_options_context(self.bounds(), draw_options(), None),
            }
        }

        // Only a text with links takes touches: any other lets them through to what it sits
        // on, as a label does.
        #[unsafe(method(pointInside:withEvent:))]
        fn point_inside(&self, point: CGPoint, event: Option<&UIEvent>) -> bool {
            self.ivars().props.borrow().as_ref().is_some_and(TextLook::has_links)
                && unsafe { msg_send![super(self), pointInside: point, withEvent: event] }
        }

        #[unsafe(method(touchesEnded:withEvent:))]
        fn touches_ended(&self, touches: &NSSet<UITouch>, event: Option<&UIEvent>) {
            let at = touches.anyObject().map(|t| t.locationInView(Some(self)));
            if !at.is_some_and(|at| self.tap_link(at)) {
                let _: () = unsafe { msg_send![super(self), touchesEnded: touches, withEvent: event] };
            }
        }

        #[unsafe(method(isAccessibilityElement))]
        fn is_accessibility_element(&self) -> bool {
            true
        }

        #[unsafe(method(accessibilityTraits))]
        fn accessibility_traits(&self) -> UIAccessibilityTraits {
            unsafe { UIAccessibilityTraitStaticText }
        }

        #[unsafe(method_id(accessibilityLabel))]
        fn accessibility_label(&self) -> Option<Retained<NSString>> {
            self.ivars().props.borrow().as_ref().map(|p| NSString::from_str(&p.text))
        }
    }
);

impl NdTextView {
    pub(crate) fn new(mtm: MainThreadMarker, props: &TextLook) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(TextIvars::default());
        let this: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: CGRect::ZERO] };
        this.setOpaque(false);
        this.setBackgroundColor(Some(&UIColor::clearColor()));
        // The text wraps, cuts and clamps at the view's width: a new size draws it again.
        this.setContentMode(objc2_ui_kit::UIViewContentMode::Redraw);
        this.set_props(props);
        this
    }

    pub(crate) fn set_props(&self, props: &TextLook) {
        self.setAlpha(props.opacity.into());
        *self.ivars().props.borrow_mut() = Some(props.clone());
        self.setNeedsDisplay();
    }

    fn family(&self) -> Option<String> {
        self.ivars().family.borrow().clone()
    }

    /// Sets the text in `family` (a theme's font override); `None` is the system font.
    pub(crate) fn set_family(&self, family: Option<&str>) {
        let family = family.map(str::to_owned);
        if *self.ivars().family.borrow() != family {
            *self.ivars().family.borrow_mut() = family;
            self.setNeedsDisplay();
        }
    }

    /// Taps on link runs report [`nd_ui::LinkClicked`] through `emit`.
    pub(crate) fn set_link_target(&self, target: Option<(nd_ui::events::Emit, crate::events::Wake)>) {
        *self.ivars().links.borrow_mut() = target;
    }

    fn tap_link(&self, at: CGPoint) -> bool {
        let Some(props) = self.ivars().props.borrow().clone().filter(TextLook::has_links) else { return false };
        let text = attributed(&props, self.family().as_deref());
        let Some(link) = crate::rich::link_at(&text, self.bounds().size.width, at) else { return false };
        if let Some((emit, wake)) = self.ivars().links.borrow().as_ref() {
            emit.emit(nd_ui::LinkClicked { link: link.clone().into() });
            wake.wake();
        }
        if props.opens_links {
            crate::rich::open(&link);
        }
        true
    }

    /// Measures in `family` when the caller knows the theme's (`Some`), else in the view's own.
    pub(crate) fn measure_in(&self, width: Option<f32>, family: Option<Option<&str>>) -> Size {
        let Some(props) = self.ivars().props.borrow().clone() else { return Size::default() };
        match family {
            Some(family) => measure_text(&props, family, width),
            None => measure_text(&props, self.family().as_deref(), width),
        }
    }
}

pub(crate) fn measure_text(props: &TextLook, family: Option<&str>, width: Option<f32>) -> Size {
    let text = attributed(props, family);
    let size = match props.clamp {
        // NSStringDrawing has no line limit: TextKit lays the cut text out as it is drawn.
        Some(clamp) => {
            let laid = crate::rich::lay_out(&text, width.map_or(1e7, f64::from), Some(clamp));
            laid.layout.usedRectForTextContainer(&laid.container).size
        }
        None => {
            let bound = CGSize::new(width.map_or(f64::MAX, f64::from), f64::MAX);
            text.boundingRectWithSize_options_context(bound, draw_options(), None).size
        }
    };
    Size { width: size.width.ceil() as f32, height: size.height.ceil() as f32 }
}

fn draw_options() -> NSStringDrawingOptions {
    NSStringDrawingOptions::UsesLineFragmentOrigin | NSStringDrawingOptions::UsesFontLeading
}

fn attributed(props: &TextLook, family: Option<&str>) -> Retained<NSAttributedString> {
    if !props.runs.is_empty() {
        return crate::rich::attributed(&props.runs, props.tabular_nums, &props.color.ui_color(), family);
    }
    let size = props.size.map_or_else(crate::look::body_size, f64::from);
    let weight = props.weight.map_or(400., |w| w.0);
    let font = if let Some(font) = family.and_then(|f| crate::rich::family_font(f, size, weight, false)) {
        font
    } else if props.tabular_nums {
        UIFont::monospacedDigitSystemFontOfSize_weight(size, props.ui_weight())
    } else {
        crate::look::system_font(size, props.ui_weight())
    };
    let color = props.color.ui_color();
    let keys = unsafe { [NSFontAttributeName, NSForegroundColorAttributeName] };
    let values: [&AnyObject; 2] = [font.as_ref(), color.as_ref()];
    let attrs = NSDictionary::from_slices(&keys, &values);
    unsafe { NSAttributedString::new_with_attributes(&NSString::from_str(&props.text), &attrs) }
}

pub(crate) fn cg_rect(rect: nd_core::Rect) -> CGRect {
    CGRect::new(
        CGPoint::new(rect.origin.x.into(), rect.origin.y.into()),
        CGSize::new(rect.size.width.into(), rect.size.height.into()),
    )
}

/// Frames `view` at `rect` in its superview through its bounds and centre: a view's frame is
/// undefined under a transform, which nd's offsets and scales are.
pub(crate) fn place(view: &UIView, rect: CGRect) {
    let bounds = CGRect::new(view.bounds().origin, rect.size);
    if view.bounds() != bounds {
        view.setBounds(bounds);
    }
    let center = CGPoint::new(rect.origin.x + rect.size.width / 2., rect.origin.y + rect.size.height / 2.);
    if view.center() != center {
        view.setCenter(center);
    }
}
