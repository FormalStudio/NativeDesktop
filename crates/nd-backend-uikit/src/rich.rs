//! Rich text on UIKit: a `RichText`'s runs as one `NSAttributedString`, and which link a point
//! in drawn text lands on.

use nd_components::rich::text_color;
use nd_theme::Theme;
use nd_ui::{RichText, SpanStyle};
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{AnyThread, Message};
use objc2_core_foundation::{CGPoint, CGSize};
use objc2_foundation::{
    NSAttributedString, NSAttributedStringKey, NSDictionary, NSMutableAttributedString, NSNumber, NSRange, NSString,
    NSURL,
};
use objc2_ui_kit::{
    NSFontAttributeName, NSForegroundColorAttributeName, NSLayoutManager, NSLineBreakMode,
    NSStrikethroughStyleAttributeName, NSTextContainer, NSTextStorage, NSUnderlineStyleAttributeName, UIApplication,
    UIColor, UIFont, UIFontDescriptorSymbolicTraits, UIFontWeight, UIFontWeightBold, UIFontWeightMedium,
    UIFontWeightRegular, UIFontWeightSemibold,
};

use crate::look::Color;

/// The attribute a link run carries its target under. Not `NSLinkAttributeName`, which makes
/// UIKit draw the run in its own link colour.
fn link_key() -> Retained<NSString> {
    NSString::from_str("NDLink")
}

/// One run as the backend draws it: its text, resolved colour, size and weight.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct RunLook {
    pub text: String,
    /// `None` draws in the text's own colour.
    pub color: Option<Color>,
    pub size: f32,
    pub weight: f32,
    pub italic: bool,
    pub mono: bool,
    pub underline: bool,
    pub strikethrough: bool,
    pub link: Option<String>,
}

/// Each run of `rich` resolved under `theme`: `size` and `weight` are the text's own, which a
/// run's style changes.
pub(crate) fn resolve(rich: &RichText, theme: &Theme, size: f32, weight: f32) -> Vec<RunLook> {
    rich.spans()
        .iter()
        .map(|s| {
            let st: &SpanStyle = &s.style;
            RunLook {
                text: s.text.to_string(),
                color: st.color().map(|c| Color::from(text_color(theme, c, None))),
                size: size * st.scale(),
                weight: st.weight(weight),
                italic: st.italic,
                mono: st.mono,
                underline: st.underlined(),
                strikethrough: st.strikethrough,
                link: st.link.as_ref().map(|l| l.to_string()),
            }
        })
        .collect()
}

pub(crate) fn ui_weight(weight: f32) -> UIFontWeight {
    unsafe {
        if weight >= 700. {
            UIFontWeightBold
        } else if weight >= 600. {
            UIFontWeightSemibold
        } else if weight >= 500. {
            UIFontWeightMedium
        } else {
            UIFontWeightRegular
        }
    }
}

/// `family` at `size`, bold from 600 up and slanted for `italic`; `None` when the family is not
/// installed. A family the theme names in place of the system's (`ThemeRefinement::font`).
pub(crate) fn family_font(family: &str, size: f64, weight: f32, italic: bool) -> Option<Retained<UIFont>> {
    let name = NSString::from_str(family);
    if UIFont::fontNamesForFamilyName(&name).count() == 0 {
        return None;
    }
    let base = UIFont::systemFontOfSize(size);
    let mut descriptor = unsafe { base.fontDescriptor() }.fontDescriptorWithFamily(&name);
    let mut traits = UIFontDescriptorSymbolicTraits::empty();
    if weight >= 600. {
        traits |= UIFontDescriptorSymbolicTraits::TraitBold;
    }
    if italic {
        traits |= UIFontDescriptorSymbolicTraits::TraitItalic;
    }
    if !traits.is_empty() {
        descriptor = descriptor.fontDescriptorWithSymbolicTraits(traits).unwrap_or(descriptor);
    }
    Some(UIFont::fontWithDescriptor_size(&descriptor, size))
}

/// The font for a run: in `family` when the theme names one, else the system font in its
/// weight, design (monospaced) and slant.
pub(crate) fn run_font(run: &RunLook, tabular: bool, family: Option<&str>) -> Retained<UIFont> {
    let size = f64::from(run.size);
    if let Some(font) = family.filter(|_| !run.mono).and_then(|f| family_font(f, size, run.weight, run.italic)) {
        return font;
    }
    let weight = ui_weight(run.weight);
    let font = if run.mono {
        UIFont::monospacedSystemFontOfSize_weight(size, weight)
    } else if tabular {
        UIFont::monospacedDigitSystemFontOfSize_weight(size, weight)
    } else {
        UIFont::systemFontOfSize_weight(size, weight)
    };
    if !run.italic {
        return font;
    }
    let descriptor = unsafe { font.fontDescriptor() };
    let traits = unsafe { descriptor.symbolicTraits() } | UIFontDescriptorSymbolicTraits::TraitItalic;
    match descriptor.fontDescriptorWithSymbolicTraits(traits) {
        Some(italic) => UIFont::fontWithDescriptor_size(&italic, size),
        None => font,
    }
}

/// The runs as one attributed string; runs without a colour of their own take `base`, and
/// text is set in `family` when the theme names one.
pub(crate) fn attributed(
    runs: &[RunLook],
    tabular: bool,
    base: &UIColor,
    family: Option<&str>,
) -> Retained<NSAttributedString> {
    let out = NSMutableAttributedString::new();
    for run in runs {
        let font = run_font(run, tabular, family);
        let color = run.color.map_or_else(|| base.retain(), Color::ui_color);
        let mut keys: Vec<&NSAttributedStringKey> =
            unsafe { vec![NSFontAttributeName, NSForegroundColorAttributeName] };
        let mut values: Vec<Retained<AnyObject>> =
            vec![Retained::into_super(Retained::into_super(font)), Retained::into_super(Retained::into_super(color))];
        let one = NSNumber::new_isize(1);
        if run.underline {
            keys.push(unsafe { NSUnderlineStyleAttributeName });
            values.push(Retained::into_super(Retained::into_super(Retained::into_super(one.clone()))));
        }
        if run.strikethrough {
            keys.push(unsafe { NSStrikethroughStyleAttributeName });
            values.push(Retained::into_super(Retained::into_super(Retained::into_super(one.clone()))));
        }
        let key = link_key();
        if let Some(link) = &run.link {
            keys.push(&key);
            values.push(Retained::into_super(Retained::into_super(NSString::from_str(link))));
        }
        let values: Vec<&AnyObject> = values.iter().map(|v| &**v).collect();
        let attrs = NSDictionary::from_slices(&keys, &values);
        let piece = unsafe { NSAttributedString::new_with_attributes(&NSString::from_str(&run.text), &attrs) };
        out.appendAttributedString(&piece);
    }
    Retained::into_super(out)
}

/// `text` laid out from the origin by TextKit, wrapped at `width`.
pub(crate) struct Laid {
    _storage: Retained<NSTextStorage>,
    pub layout: Retained<NSLayoutManager>,
    pub container: Retained<NSTextContainer>,
}

/// `clamp` cuts the text to that many lines, the last ending as the line break mode says.
pub(crate) fn lay_out(text: &NSAttributedString, width: f64, clamp: Option<(usize, NSLineBreakMode)>) -> Laid {
    let storage = NSTextStorage::new();
    storage.appendAttributedString(text);
    let layout = NSLayoutManager::new();
    let container = NSTextContainer::initWithSize(NSTextContainer::alloc(), CGSize::new(width.max(1.), 1e7));
    container.setLineFragmentPadding(0.);
    if let Some((lines, mode)) = clamp {
        container.setMaximumNumberOfLines(lines);
        container.setLineBreakMode(mode);
    }
    layout.addTextContainer(&container);
    storage.addLayoutManager(&layout);
    layout.ensureLayoutForTextContainer(&container);
    Laid { _storage: storage, layout, container }
}

/// The link under `point`, in the coordinates `text` is laid out in from the origin, wrapped
/// at `width`.
pub(crate) fn link_at(text: &NSAttributedString, width: f64, point: CGPoint) -> Option<String> {
    let Laid { layout, container, .. } = lay_out(text, width, None);
    let used = layout.usedRectForTextContainer(&container);
    let inside = point.x >= used.origin.x
        && point.y >= used.origin.y
        && point.x <= used.origin.x + used.size.width
        && point.y <= used.origin.y + used.size.height;
    if !inside {
        return None;
    }
    let mut fraction = 0.;
    let index = unsafe {
        layout.characterIndexForPoint_inTextContainer_fractionOfDistanceBetweenInsertionPoints(
            point,
            &container,
            &mut fraction,
        )
    };
    if index >= text.length() {
        return None;
    }
    let range: *mut NSRange = std::ptr::null_mut();
    let value = unsafe { text.attribute_atIndex_effectiveRange(&link_key(), index, range) }?;
    value.downcast::<NSString>().ok().map(|s| s.to_string())
}

/// Opens `link` with the system: a URL in the app that handles it.
pub(crate) fn open(link: &str) {
    let Some(mtm) = objc2_foundation::MainThreadMarker::new() else { return };
    let Some(url) = NSURL::URLWithString(&NSString::from_str(link)).filter(|u| u.scheme().is_some()) else {
        return;
    };
    unsafe {
        UIApplication::sharedApplication(mtm).openURL_options_completionHandler(&url, &NSDictionary::new(), None)
    };
}
