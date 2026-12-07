//! `glass()` on the system material (ARCHITECTURE.md 4): a `UIVisualEffectView` with
//! `UIGlassEffect` on iOS 26 and later, a system material blur below. The node's children live
//! in an [`NdLayerView`] inside the effect view's content view, so the material draws behind
//! them.

use nd_components::GlassProps;
use nd_theme::GlassVariant;
use objc2::rc::Retained;
use objc2::runtime::AnyClass;
use objc2::{MainThreadOnly, msg_send, sel};
use objc2_foundation::MainThreadMarker;
use objc2_quartz_core::kCACornerCurveContinuous;
use objc2_ui_kit::{
    UIBlurEffect, UIBlurEffectStyle, UIButtonConfiguration, UIGlassContainerEffect, UIGlassEffect, UIGlassEffectStyle,
    UIView, UIViewAutoresizing, UIVisualEffect, UIVisualEffectView,
};

use crate::look::{Color, ViewLook, length};
use crate::views::NdLayerView;

/// Liquid Glass is available: iOS 26 or later, where the class exists.
pub(crate) fn has_liquid_glass() -> bool {
    AnyClass::get(c"UIGlassEffect").is_some()
}

/// The glass button configurations are available (iOS 26).
pub(crate) fn has_glass_buttons() -> bool {
    let class = <UIButtonConfiguration as objc2::ClassType>::class();
    unsafe { msg_send![class, respondsToSelector: sel!(glassButtonConfiguration)] }
}

/// Glass this short or narrower is a control, which the HIG draws as a capsule or a circle;
/// anything bigger is a surface, square unless the app rounds it.
const CONTROL_MAX: f64 = 64.;

/// The corner radius the glass draws at `size`: the app's when it sets one; otherwise half the
/// short side for a control-sized element (a capsule, or a circle when square), none for a large
/// surface.
fn radius(props: &GlassProps, size: (f64, f64)) -> f64 {
    match props.style.corner_radii.top_left {
        Some(r) => f64::from(length(r)),
        None => {
            let short = size.0.min(size.1);
            if short > 0. && short <= CONTROL_MAX { short / 2. } else { 0. }
        }
    }
}

fn fill(content: &UIView, into: &UIView) {
    content.setFrame(into.bounds());
    content.setAutoresizingMask(UIViewAutoresizing::FlexibleWidth | UIViewAutoresizing::FlexibleHeight);
    into.addSubview(content);
}

pub(crate) struct GlassNative {
    effect: Retained<UIVisualEffectView>,
    pub content: Retained<NdLayerView>,
    props: GlassProps,
    radius_scale: f32,
}

impl GlassNative {
    pub fn new(mtm: MainThreadMarker, props: &GlassProps) -> Self {
        let content = NdLayerView::new(mtm, &ViewLook::default());
        let effect = UIVisualEffectView::initWithEffect(UIVisualEffectView::alloc(mtm), None);
        fill(&content, &effect.contentView());
        let this = Self { effect, content, props: props.clone(), radius_scale: 1. };
        this.apply();
        this
    }

    pub fn view(&self) -> &UIView {
        &self.effect
    }

    pub fn update(&mut self, props: &GlassProps) {
        if self.props != *props {
            self.props = props.clone();
            self.apply();
        }
    }

    /// The frame nd laid the glass out at: a capsule's radius follows it.
    pub fn set_frame(&self, rect: objc2_core_foundation::CGRect) {
        crate::views::place(&self.effect, rect);
        if self.props.style.corner_radii.top_left.is_none() {
            self.apply();
        }
    }

    pub fn set_radius_scale(&mut self, scale: f32) {
        if self.radius_scale != scale {
            self.radius_scale = scale;
            self.apply();
        }
    }

    fn apply(&self) {
        let mtm = MainThreadMarker::from(&*self.effect);
        let size = self.effect.bounds().size;
        let explicit = self.props.style.corner_radii.top_left.is_some();
        let r =
            radius(&self.props, (size.width, size.height)) * if explicit { f64::from(self.radius_scale) } else { 1. };
        let tint = self.props.tint.map(|t| Color::from(t).ui_color());
        let effect: Retained<UIVisualEffect> = if has_liquid_glass() {
            let glass = UIGlassEffect::effectWithStyle(
                match self.props.variant {
                    GlassVariant::Regular => UIGlassEffectStyle::Regular,
                    GlassVariant::Clear => UIGlassEffectStyle::Clear,
                },
                mtm,
            );
            glass.setTintColor(tint.as_deref());
            glass.setInteractive(self.props.interactive);
            Retained::into_super(glass)
        } else {
            let style = match self.props.variant {
                GlassVariant::Regular => UIBlurEffectStyle::SystemMaterial,
                GlassVariant::Clear => UIBlurEffectStyle::SystemUltraThinMaterial,
            };
            // The blur has no tint of its own: the tint lays over it.
            let look = ViewLook { background: self.props.tint.map(Color::from), ..ViewLook::default() };
            self.content.set_props(&look);
            Retained::into_super(UIBlurEffect::effectWithStyle(style, mtm))
        };
        self.effect.setEffect(Some(&effect));
        let layer = self.effect.layer();
        layer.setCornerRadius(r);
        layer.setCornerCurve(unsafe { kCACornerCurveContinuous });
        self.effect.setClipsToBounds(r > 0.);
    }
}

/// `glass_group()`: a `UIGlassContainerEffect` on 26 and later, which merges glass shapes
/// closer than its spacing; a plain container below.
pub(crate) struct GlassGroupNative {
    outer: Retained<UIView>,
    pub content: Retained<NdLayerView>,
}

impl GlassGroupNative {
    pub fn new(mtm: MainThreadMarker, spacing: f32) -> Self {
        let content = NdLayerView::new(mtm, &ViewLook::default());
        let outer: Retained<UIView> = if has_liquid_glass() {
            let group = UIGlassContainerEffect::new(mtm);
            group.setSpacing(spacing.into());
            let effect = UIVisualEffectView::initWithEffect(UIVisualEffectView::alloc(mtm), Some(&group));
            fill(&content, &effect.contentView());
            Retained::into_super(effect)
        } else {
            let outer = UIView::new(mtm);
            fill(&content, &outer);
            outer
        };
        Self { outer, content }
    }

    pub fn view(&self) -> &UIView {
        &self.outer
    }

    pub fn set_spacing(&self, spacing: f32) {
        let Some(effect) = self.outer.downcast_ref::<UIVisualEffectView>() else { return };
        if let Some(group) = effect.effect().and_then(|e| e.downcast::<UIGlassContainerEffect>().ok()) {
            group.setSpacing(spacing.into());
            effect.setEffect(Some(&group));
        }
    }
}
