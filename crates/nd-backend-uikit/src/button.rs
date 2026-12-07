//! The native push button: UIKit's own `UIButton` with a `UIButton.Configuration`, its primary
//! action routed into the event queue. Bezels map to the configuration styles (Liquid Glass on
//! iOS 26, filled, gray, plain), variants to its colours; a corner radius is ignored with one
//! dev warning naming `.drawn()`.

use std::cell::{Cell, RefCell};
use std::ptr::NonNull;

use block2::RcBlock;
use nd_core::Size;
use nd_ui::events::Emit;
use nd_ui::prelude::Hsla;
use nd_ui::{Bezel, ButtonProps, ButtonVariant, ClickEvent};
use objc2::rc::Retained;
use objc2_core_foundation::CGSize;
use objc2_foundation::{MainThreadMarker, NSString};
use objc2_ui_kit::{
    NSObjectUIAccessibility, UIAction, UIButton, UIButtonConfiguration, UIButtonConfigurationCornerStyle,
    UIButtonConfigurationSize, UIColor, UIImage,
};

use crate::events::Wake;
use crate::glass::has_glass_buttons;
use crate::look::Color;

thread_local! {
    static WARNED_RADIUS: Cell<bool> = const { Cell::new(false) };
}

/// A `UIAction` that reports a click on the node: a button's primary action, or a bar button
/// item's.
pub(crate) fn click_action(
    mtm: MainThreadMarker,
    emit: Emit,
    wake: Wake,
    title: &str,
    image: Option<&UIImage>,
) -> Retained<UIAction> {
    let handler = RcBlock::new(move |_: NonNull<UIAction>| {
        emit.emit(ClickEvent);
        wake.wake();
    });
    unsafe {
        UIAction::actionWithTitle_image_identifier_handler(
            &NSString::from_str(title),
            image,
            None,
            RcBlock::as_ptr(&handler),
            mtm,
        )
    }
}

impl NativeButton {
    /// Reports a click as the button's primary action does, for automation.
    pub fn press(&self) {
        self.emit.emit(ClickEvent);
        self.wake.wake();
    }
}

pub(crate) struct NativeButton {
    pub button: Retained<UIButton>,
    emit: Emit,
    wake: Wake,
    props: RefCell<ButtonProps>,
    /// The accent a theme override sets for the button's subtree.
    accent: Cell<Option<Hsla>>,
}

fn prominent(props: &ButtonProps) -> bool {
    matches!(props.variant, ButtonVariant::Primary | ButtonVariant::Accent)
}

/// The configuration style for the bezel and variant.
fn configuration(mtm: MainThreadMarker, props: &ButtonProps) -> Retained<UIButtonConfiguration> {
    let glass = has_glass_buttons();
    let config = match props.bezel {
        Bezel::Glass | Bezel::Circle | Bezel::Toolbar if glass && prominent(props) => {
            UIButtonConfiguration::prominentGlassButtonConfiguration(mtm)
        }
        Bezel::Glass | Bezel::Circle | Bezel::Toolbar if glass => UIButtonConfiguration::glassButtonConfiguration(mtm),
        Bezel::Borderless | Bezel::Plain | Bezel::Toolbar => UIButtonConfiguration::plainButtonConfiguration(mtm),
        _ if prominent(props) => UIButtonConfiguration::filledButtonConfiguration(mtm),
        _ if props.variant == ButtonVariant::Destructive => UIButtonConfiguration::tintedButtonConfiguration(mtm),
        _ => UIButtonConfiguration::grayButtonConfiguration(mtm),
    };
    if props.bezel == Bezel::Circle {
        config.setCornerStyle(UIButtonConfigurationCornerStyle::Capsule);
    }
    config.setButtonSize(UIButtonConfigurationSize::Medium);
    config
}

impl NativeButton {
    pub fn new(mtm: MainThreadMarker, emit: Emit, wake: Wake, props: &ButtonProps) -> Self {
        let action = click_action(mtm, emit.clone(), wake.clone(), "", None);
        let button = UIButton::buttonWithConfiguration_primaryAction(&configuration(mtm, props), Some(&action));
        let this = Self { button, emit, wake, props: RefCell::new(props.clone()), accent: Cell::new(None) };
        this.apply(props);
        this
    }

    pub fn props(&self) -> ButtonProps {
        self.props.borrow().clone()
    }

    /// The action a bar button item standing for this button runs.
    pub fn bar_action(&self) -> Retained<UIAction> {
        let props = self.props.borrow();
        let image = props.icon.as_deref().and_then(crate::icons::symbol);
        let mtm = MainThreadMarker::from(&*self.button);
        click_action(mtm, self.emit.clone(), self.wake.clone(), &props.label, image.as_deref())
    }

    pub fn update(&self, new: &ButtonProps) {
        *self.props.borrow_mut() = new.clone();
        self.apply(new);
    }

    /// The theme's accent at this button, when a theme override set one.
    pub fn set_accent(&self, accent: Option<Hsla>) {
        if self.accent.replace(accent) != accent {
            self.apply(&self.props.borrow());
        }
    }

    fn apply(&self, props: &ButtonProps) {
        let mtm = MainThreadMarker::from(&*self.button);
        let config = configuration(mtm, props);
        let title = NSString::from_str(&props.label);
        config.setTitle((!props.label.is_empty()).then_some(&*title));
        let image = props.icon.as_deref().and_then(crate::icons::symbol);
        config.setImage(image.as_deref());
        config.setImagePadding(6.);
        let accent = self.accent.get().map(|c| Color::from(c).ui_color());
        let explicit = props.style.background.as_ref().and_then(|f| f.color()).and_then(|b| b.as_solid());
        let background = explicit.map(|c| Color::from(c).ui_color()).or_else(|| match props.variant {
            ButtonVariant::Primary | ButtonVariant::Accent => accent.clone(),
            ButtonVariant::Destructive if prominent(props) => Some(UIColor::systemRedColor()),
            _ => None,
        });
        if let Some(background) = &background {
            config.setBaseBackgroundColor(Some(background));
        }
        // A toggle draws its glyph in the accent when on and secondary when off, as the system's
        // own toggles in a bar do.
        let toggle = match props.checked {
            Some(true) => Some(accent.clone().unwrap_or_else(UIColor::tintColor)),
            Some(false) if props.label.is_empty() => Some(UIColor::secondaryLabelColor()),
            _ => None,
        };
        let foreground = props
            .style
            .text
            .color
            .map(|c| Color::from(c).ui_color())
            .or(toggle)
            .or_else(|| (props.variant == ButtonVariant::Destructive).then(UIColor::systemRedColor))
            .or_else(|| (props.bezel == Bezel::Plain).then(UIColor::labelColor))
            .or_else(|| (!prominent(props)).then_some(accent).flatten());
        if let Some(foreground) = &foreground {
            config.setBaseForegroundColor(Some(foreground));
        }
        self.button.setConfiguration(Some(&config));
        self.button.setEnabled(props.enabled);
        self.button.setSelected(props.checked == Some(true));
        let label = props.tooltip.as_deref().filter(|_| props.label.is_empty()).map(NSString::from_str);
        if label.is_some() {
            self.button.setAccessibilityLabel(label.as_deref(), MainThreadMarker::from(&*self.button));
        }
        if props.style.corner_radii.top_left.is_some() && cfg!(debug_assertions) && !WARNED_RADIUS.replace(true) {
            eprintln!("nd: UIButton cannot draw a custom corner radius; it is ignored. Use .drawn() for that look.");
        }
    }

    /// The control's own size for its title, image and the configuration's metrics.
    pub fn measure(&self) -> Size {
        let size = self.button.sizeThatFits(CGSize::new(f64::MAX, f64::MAX));
        Size { width: size.width.ceil() as f32, height: size.height.ceil() as f32 }
    }
}
