//! The iOS preset's inputs, read from UIKit (ARCHITECTURE.md 3.10): semantic colours resolved
//! under both interface styles, Dynamic Type sizes of the text styles, button heights and
//! reduce motion. Native views never use these; they resolve their own colours. Composed
//! content reads them as tokens, and [`AppearanceObserver`] re-reads them when the user switches
//! light and dark, the text size or reduce motion.

use std::cell::RefCell;
use std::rc::{Rc, Weak};

use nd_theme::{OsTheme, PaletteRefinement, Scheme, SystemMetrics};
use nd_ui::prelude::{Hsla, Rgba};
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{DefinedClass, MainThreadOnly, define_class, msg_send, sel};
use objc2_foundation::{MainThreadMarker, NSNotification, NSNotificationCenter, NSObject, NSObjectProtocol, NSString};
use objc2_ui_kit::{
    UIAccessibilityIsReduceMotionEnabled, UIAccessibilityReduceMotionStatusDidChangeNotification, UIButton,
    UIButtonConfiguration, UIButtonConfigurationSize, UIColor, UIContentSizeCategoryDidChangeNotification, UIFont,
    UIFontTextStyle, UIFontTextStyleBody, UIFontTextStyleCaption1, UIFontTextStyleFootnote, UIFontTextStyleHeadline,
    UIFontTextStyleLargeTitle, UIFontTextStyleTitle1, UITraitCollection, UIUserInterfaceStyle,
};

/// `color` in sRGB, as resolved; UIKit's extended range is clamped into it.
pub(crate) fn hsla(color: &UIColor) -> Option<Hsla> {
    let (mut r, mut g, mut b, mut a) = (0., 0., 0., 0.);
    let ok = unsafe { color.getRed_green_blue_alpha(&mut r, &mut g, &mut b, &mut a) };
    ok.then(|| {
        let c = |v: f64| v.clamp(0., 1.) as f32;
        Rgba { r: c(r), g: c(g), b: c(b), a: c(a) }.into()
    })
}

/// The semantic colour behind each base token, resolved under `traits`.
fn palette(traits: &UITraitCollection) -> PaletteRefinement {
    let at = |c: Retained<UIColor>| hsla(&c.resolvedColorWithTraitCollection(traits));
    PaletteRefinement {
        surface: at(UIColor::systemBackgroundColor()),
        surface_sidebar: at(UIColor::secondarySystemBackgroundColor()),
        surface_raised: at(UIColor::secondarySystemBackgroundColor()),
        surface_overlay: at(UIColor::secondarySystemGroupedBackgroundColor()),
        text_primary: at(UIColor::labelColor()),
        text_secondary: at(UIColor::secondaryLabelColor()),
        text_tertiary: at(UIColor::tertiaryLabelColor()),
        accent: at(UIColor::tintColor()),
        on_accent: at(UIColor::whiteColor()),
        accent_container: None,
        on_accent_container: at(UIColor::labelColor()),
        accent_text: None,
        separator: at(UIColor::separatorColor()),
        selection: at(UIColor::systemGray4Color()),
        danger: at(UIColor::systemRedColor()),
        success: at(UIColor::systemGreenColor()),
        warning: at(UIColor::systemOrangeColor()),
    }
}

/// The scheme `traits` resolve to.
pub fn scheme_of(traits: &UITraitCollection) -> Scheme {
    match unsafe { traits.userInterfaceStyle() } {
        UIUserInterfaceStyle::Dark => Scheme::Dark,
        _ => Scheme::Light,
    }
}

/// The interface style that forces `scheme`; `Unspecified` follows the system.
pub fn style_for(scheme: Option<Scheme>) -> UIUserInterfaceStyle {
    match scheme {
        Some(Scheme::Light) => UIUserInterfaceStyle::Light,
        Some(Scheme::Dark) => UIUserInterfaceStyle::Dark,
        None => UIUserInterfaceStyle::Unspecified,
    }
}

fn text_size(style: &UIFontTextStyle) -> Option<f32> {
    Some(unsafe { UIFont::preferredFontForTextStyle(style).pointSize() } as f32)
}

/// The height UIKit gives a button of `size`, at the current text size.
fn control_height(mtm: MainThreadMarker, size: UIButtonConfigurationSize) -> Option<f32> {
    let config = UIButtonConfiguration::grayButtonConfiguration(mtm);
    config.setButtonSize(size);
    config.setTitle(Some(&NSString::from_str("X")));
    let probe = UIButton::buttonWithConfiguration_primaryAction(&config, None);
    Some(probe.intrinsicContentSize().height as f32).filter(|h| *h > 0.)
}

/// The user's reduce motion setting.
pub(crate) fn reduce_motion() -> bool {
    UIAccessibilityIsReduceMotionEnabled()
}

/// Everything the iOS preset reads from the OS, for both schemes.
pub fn os_theme(mtm: MainThreadMarker) -> OsTheme {
    // SAFETY: on the main thread, which the marker proves.
    let current = unsafe { UITraitCollection::currentTraitCollection() };
    let mut os = OsTheme { scheme: Some(scheme_of(&current)), ..OsTheme::default() };
    for scheme in [Scheme::Light, Scheme::Dark] {
        let traits = UITraitCollection::traitCollectionWithUserInterfaceStyle(style_for(Some(scheme)));
        *os.palettes.get_mut(scheme) = palette(&traits);
    }
    os.metrics = SystemMetrics {
        caption: text_size(unsafe { UIFontTextStyleCaption1 }),
        footnote: text_size(unsafe { UIFontTextStyleFootnote }),
        body: text_size(unsafe { UIFontTextStyleBody }),
        headline: text_size(unsafe { UIFontTextStyleHeadline }),
        title: text_size(unsafe { UIFontTextStyleTitle1 }),
        large_title: text_size(unsafe { UIFontTextStyleLargeTitle }),
        control_small: control_height(mtm, UIButtonConfigurationSize::Small),
        control_regular: control_height(mtm, UIButtonConfigurationSize::Medium),
        control_large: control_height(mtm, UIButtonConfigurationSize::Large),
        reduce_motion: nd_theme::reduce_motion_or_env(Some(reduce_motion())),
    };
    os.fonts = nd_theme::fonts::resolve();
    os
}

type Callback = Rc<dyn Fn()>;

thread_local! {
    /// Every live observer's callback. Interface style changes reach UIKit's views and view
    /// controllers, not a notification, so each window's controller calls them from here.
    static OBSERVERS: RefCell<Vec<Weak<dyn Fn()>>> = const { RefCell::new(Vec::new()) };
}

/// A window's traits changed in a way the theme reads (interface style, text size): every
/// observer re-reads the OS on the next turn.
pub(crate) fn appearance_changed() {
    let callbacks: Vec<Callback> = OBSERVERS.with_borrow_mut(|o| {
        o.retain(|w| w.strong_count() > 0);
        o.iter().filter_map(Weak::upgrade).collect()
    });
    for callback in callbacks {
        crate::events::defer(move || callback());
    }
}

pub struct ObserverIvars {
    callback: Callback,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements and this type does not implement Drop.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = ObserverIvars]
    struct NdAppearanceObserver;

    unsafe impl NSObjectProtocol for NdAppearanceObserver {}

    impl NdAppearanceObserver {
        #[unsafe(method(ndAppearanceChanged:))]
        fn changed(&self, _n: &NSNotification) {
            let callback = self.ivars().callback.clone();
            crate::events::defer(move || callback());
        }
    }
);

/// Calls back after the user switches light and dark, changes the text size or reduce motion.
/// Stops observing when dropped.
pub struct AppearanceObserver {
    observer: Retained<NdAppearanceObserver>,
    _callback: Callback,
}

impl AppearanceObserver {
    pub fn new(mtm: MainThreadMarker, callback: impl Fn() + 'static) -> Self {
        let callback: Callback = Rc::new(callback);
        OBSERVERS.with_borrow_mut(|o| o.push(Rc::downgrade(&callback)));
        let observer = NdAppearanceObserver::alloc(mtm).set_ivars(ObserverIvars { callback: callback.clone() });
        let observer: Retained<NdAppearanceObserver> = unsafe { msg_send![super(observer), init] };
        let target: &AnyObject = &observer;
        let center = NSNotificationCenter::defaultCenter();
        for name in unsafe {
            [UIContentSizeCategoryDidChangeNotification, UIAccessibilityReduceMotionStatusDidChangeNotification]
        } {
            unsafe {
                center.addObserver_selector_name_object(target, sel!(ndAppearanceChanged:), Some(name), None);
            }
        }
        Self { observer, _callback: callback }
    }
}

impl Drop for AppearanceObserver {
    fn drop(&mut self) {
        let target: &AnyObject = &self.observer;
        unsafe { NSNotificationCenter::defaultCenter().removeObserver(target) };
    }
}
