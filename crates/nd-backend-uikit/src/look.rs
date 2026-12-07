//! What the UIKit views draw, resolved from `nd-ui` props. Layout fields of a style arrive as
//! frames; only the visual part is read here.

use nd_gpui::gpui::{Overflow, TextOverflow, Visibility, WhiteSpace};
use nd_ui::StyleRefinement;
use nd_ui::prelude::{AbsoluteLength, FontWeight, Hsla, px};
use objc2::rc::Retained;
use objc2_ui_kit::{NSLineBreakMode, UIColor, UIFont, UIFontTextStyleBody, UIFontWeight, UITraitCollection};

/// A colour as the views resolve it: system colours are dynamic `UIColor`s, resolved under the
/// view's trait collection, so light/dark changes need no update where UIKit resolves them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Color {
    Rgba(f32, f32, f32, f32),
    /// `systemBackgroundColor`.
    Background,
    Label,
}

impl Color {
    pub fn ui_color(self) -> Retained<UIColor> {
        match self {
            Color::Rgba(r, g, b, a) => UIColor::colorWithRed_green_blue_alpha(r.into(), g.into(), b.into(), a.into()),
            Color::Background => UIColor::systemBackgroundColor(),
            Color::Label => UIColor::labelColor(),
        }
    }

    /// The colour as Core Animation takes it, resolved under `traits`: a layer's colours do not
    /// follow the appearance by themselves, so a view sets them again when its traits change.
    pub fn cg(self, traits: &UITraitCollection) -> Retained<objc2_core_graphics::CGColor> {
        let color = self.ui_color().resolvedColorWithTraitCollection(traits);
        // SAFETY: a resolved colour's CGColor lives as long as the colour, which it is retained past.
        unsafe { color.CGColor() }
    }
}

impl From<Hsla> for Color {
    fn from(color: Hsla) -> Self {
        let c = color.to_rgb();
        Color::Rgba(c.r, c.g, c.b, c.a)
    }
}

/// gpui's default rem, which `rems(..)` lengths resolve against until the theme sets one.
const REM: f32 = 16.;

pub(crate) fn length(l: AbsoluteLength) -> f32 {
    l.to_pixels(px(REM)).as_f32()
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ViewLook {
    pub background: Option<Color>,
    /// Top left, top right, bottom right, bottom left.
    pub corner_radii: [f32; 4],
    pub border: Option<(f32, Color)>,
    pub opacity: f32,
    /// `visibility: hidden`: the view keeps its frame but shows nothing and takes no touches.
    pub hidden: bool,
    /// A move and scale about the centre that layout never sees.
    pub transform: nd_ui::Transform,
    /// `overflow_hidden()`: subviews are clipped to the view, rounded corners included.
    pub clips: bool,
    /// On its way out (`exit_to`): drawn, but no touch lands in it and accessibility skips it.
    pub inert: bool,
    pub shadow: Option<Shadow>,
}

/// The one drop shadow Core Animation casts for a view: of a style's `box_shadow` list, the
/// outer one with the widest blur.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Shadow {
    pub color: Color,
    pub offset: (f32, f32),
    pub blur: f32,
    pub spread: f32,
}

impl Shadow {
    fn of(style: &StyleRefinement) -> Option<Self> {
        let shadow = style
            .box_shadow
            .as_ref()?
            .iter()
            .filter(|s| !s.inset && s.color.a > 0.)
            .max_by(|a, b| a.blur_radius.as_f32().total_cmp(&b.blur_radius.as_f32()))?;
        Some(Self {
            color: shadow.color.into(),
            offset: (shadow.offset.x.as_f32(), shadow.offset.y.as_f32()),
            blur: shadow.blur_radius.as_f32(),
            spread: shadow.spread_radius.as_f32(),
        })
    }
}

impl Default for ViewLook {
    fn default() -> Self {
        Self {
            background: None,
            corner_radii: [0.; 4],
            border: None,
            opacity: 1.,
            hidden: false,
            transform: nd_ui::Transform::default(),
            clips: false,
            inert: false,
            shadow: None,
        }
    }
}

impl ViewLook {
    pub fn from_style(style: &StyleRefinement) -> Self {
        let background = style.background.as_ref().and_then(|f| f.color()).and_then(|b| b.as_solid()).map(Color::from);
        let r = &style.corner_radii;
        let corner_radii = [r.top_left, r.top_right, r.bottom_right, r.bottom_left].map(|r| r.map_or(0., length));
        let border_width = style.border_widths.top.map(length).unwrap_or(0.);
        let border = (border_width > 0.).then(|| (border_width, style.border_color.map_or(Color::Label, Color::from)));
        Self {
            background,
            corner_radii,
            border,
            opacity: style.opacity.unwrap_or(1.),
            hidden: style.visibility == Some(Visibility::Hidden),
            transform: nd_ui::Transform::default(),
            clips: style.overflow.x == Some(Overflow::Hidden) && style.overflow.y == Some(Overflow::Hidden),
            inert: false,
            shadow: Shadow::of(style),
        }
    }

    /// A `div`'s look: its style and transform. Hover styles have no touch meaning.
    pub fn of_div(div: &nd_ui::DivProps) -> Self {
        let mut look = Self::from_style(&div.style);
        look.transform = div.transform;
        look.inert = div.inert;
        look
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct TextLook {
    pub text: String,
    /// Points; `None` is the body text style's size, which follows Dynamic Type.
    pub size: Option<f32>,
    pub weight: Option<FontWeight>,
    pub color: Color,
    pub tabular_nums: bool,
    pub opacity: f32,
    /// The runs of rich text, resolved under the node's theme; empty for plain text.
    pub runs: Vec<crate::rich::RunLook>,
    pub opens_links: bool,
    /// The lines the text is cut to and how the last one ends: one for `whitespace_nowrap()`
    /// (`truncate()`), or `line_clamp(n)`'s, with an ellipsis where `text_ellipsis()` asks.
    pub clamp: Option<(usize, NSLineBreakMode)>,
}

/// What [`TextLook::clamp`] reads from a text style.
fn clamp(style: &StyleRefinement) -> Option<(usize, NSLineBreakMode)> {
    let cut = style.text.text_overflow.as_ref().map(|o| match o {
        TextOverflow::Truncate(_) => NSLineBreakMode::ByTruncatingTail,
        TextOverflow::TruncateStart(_) => NSLineBreakMode::ByTruncatingHead,
        TextOverflow::TruncateMiddle(_) => NSLineBreakMode::ByTruncatingMiddle,
    });
    if style.text.white_space == Some(WhiteSpace::Nowrap) {
        return Some((1, cut.unwrap_or(NSLineBreakMode::ByClipping)));
    }
    style.text.line_clamp.map(|lines| (lines.max(1), cut.unwrap_or(NSLineBreakMode::ByWordWrapping)))
}

/// The body text style's size at the user's Dynamic Type setting.
pub(crate) fn body_size() -> f64 {
    unsafe { UIFont::preferredFontForTextStyle(UIFontTextStyleBody).pointSize() }
}

/// The system font at `size` points and `weight`. A size one of the text styles has at the
/// user's Dynamic Type setting (the theme's type scale is read from them) is that style's font,
/// with the line height and tracking UIKit's own labels and cells use; any other size scales
/// with Dynamic Type as body text does.
pub(crate) fn system_font(size: f64, weight: UIFontWeight) -> Retained<UIFont> {
    use objc2_ui_kit::{
        UIFontDescriptorTraitsAttribute, UIFontMetrics, UIFontTextStyleCallout, UIFontTextStyleCaption1,
        UIFontTextStyleCaption2, UIFontTextStyleFootnote, UIFontTextStyleLargeTitle, UIFontTextStyleSubheadline,
        UIFontTextStyleTitle1, UIFontTextStyleTitle2, UIFontTextStyleTitle3, UIFontWeightRegular, UIFontWeightTrait,
    };
    let styles = unsafe {
        [
            UIFontTextStyleBody,
            UIFontTextStyleCallout,
            UIFontTextStyleSubheadline,
            UIFontTextStyleFootnote,
            UIFontTextStyleCaption1,
            UIFontTextStyleCaption2,
            UIFontTextStyleTitle3,
            UIFontTextStyleTitle2,
            UIFontTextStyleTitle1,
            UIFontTextStyleLargeTitle,
        ]
    };
    let styled = styles
        .into_iter()
        .map(UIFont::preferredFontForTextStyle)
        .find(|f| (unsafe { f.pointSize() } - size).abs() < 0.01);
    let Some(font) = styled else {
        let font = UIFont::systemFontOfSize_weight(size, weight);
        return UIFontMetrics::defaultMetrics().scaledFontForFont(&font);
    };
    if weight == unsafe { UIFontWeightRegular } {
        return font;
    }
    let weight = objc2_foundation::NSNumber::new_f64(weight);
    let traits = objc2_foundation::NSDictionary::from_slices(&[unsafe { UIFontWeightTrait }], &[&*weight]);
    let attributes = objc2_foundation::NSDictionary::from_slices(
        &[unsafe { UIFontDescriptorTraitsAttribute }],
        &[traits.as_ref() as &objc2::runtime::AnyObject],
    );
    // SAFETY: the traits attribute takes a dictionary of trait keys to numbers.
    let descriptor = unsafe { font.fontDescriptor().fontDescriptorByAddingAttributes(&attributes) };
    UIFont::fontWithDescriptor_size(&descriptor, 0.)
}

impl TextLook {
    /// `theme` is the node's, which rich text resolves its colour tokens under; plain text
    /// needs none.
    pub fn from_props(props: &nd_ui::TextProps, theme: Option<&nd_theme::Theme>) -> Self {
        let style = &props.style;
        let mut look = Self {
            text: props.text.to_string(),
            size: style.text.font_size.map(length),
            weight: style.text.font_weight,
            color: style.text.color.map_or(Color::Label, Color::from),
            tabular_nums: props.tabular_nums,
            opacity: style.opacity.unwrap_or(1.),
            runs: Vec::new(),
            opens_links: props.opens_links,
            clamp: clamp(style),
        };
        if let (Some(rich), Some(theme)) = (&props.rich, theme) {
            let size = look.size.unwrap_or(body_size() as f32);
            let weight = look.weight.map_or(400., |w| w.0);
            look.runs = crate::rich::resolve(rich, theme, size, weight);
        }
        look
    }

    pub fn has_links(&self) -> bool {
        self.runs.iter().any(|r| r.link.is_some())
    }

    pub fn ui_weight(&self) -> UIFontWeight {
        crate::rich::ui_weight(self.weight.map_or(400., |w| w.0))
    }
}

/// The `UIFont` for an element's text style: the system's families become the system font with
/// that design, any other family is looked up by name. `None` when the style names no font,
/// size or weight, so the control keeps its own.
pub(crate) fn ui_font(style: &StyleRefinement, default_size: f64) -> Option<Retained<UIFont>> {
    use objc2_foundation::NSString;
    use objc2_ui_kit::{UIFontDescriptorSystemDesignMonospaced, UIFontDescriptorSystemDesignRounded};
    let text = &style.text;
    if text.font_family.is_none() && text.font_size.is_none() && text.font_weight.is_none() {
        return None;
    }
    let size = text.font_size.map_or(default_size, |s| f64::from(length(s)));
    let weight = crate::rich::ui_weight(text.font_weight.map_or(400., |w| w.0));
    let system = system_font(size, weight);
    // The system's families are private (`.AppleSystemUIFont`, `..Rounded`, `..Monospaced`, as
    // the theme's font tokens name them): UIFont builds them from a design, never by name.
    let design = match text.font_family.as_deref() {
        None => return Some(system),
        Some(family) => match family.strip_prefix(".AppleSystemUIFont") {
            Some("") => return Some(system),
            Some("Rounded") => unsafe { UIFontDescriptorSystemDesignRounded },
            Some("Monospaced") => unsafe { UIFontDescriptorSystemDesignMonospaced },
            _ => return UIFont::fontWithName_size(&NSString::from_str(family), size).or(Some(system)),
        },
    };
    let descriptor = unsafe { system.fontDescriptor() }.fontDescriptorWithDesign(design)?;
    Some(UIFont::fontWithDescriptor_size(&descriptor, size))
}

#[cfg(test)]
mod tests {
    use objc2_ui_kit::{UIFontTextStyleSubheadline, UIFontWeightRegular, UIFontWeightSemibold};

    use super::*;

    #[test]
    fn text_style_sizes_take_the_text_styles_fonts() {
        // SAFETY: UIFont's metrics are plain reads of an immutable font.
        unsafe {
            let body = UIFont::preferredFontForTextStyle(UIFontTextStyleBody);
            let regular = system_font(body_size(), UIFontWeightRegular);
            assert_eq!(regular.fontName(), body.fontName());
            assert_eq!(regular.lineHeight(), body.lineHeight());
            let semibold = system_font(body_size(), UIFontWeightSemibold);
            assert_eq!(semibold.pointSize(), body.pointSize());
            assert_eq!(semibold.lineHeight(), body.lineHeight());
            assert_ne!(semibold.fontName(), body.fontName());
            let sub = UIFont::preferredFontForTextStyle(UIFontTextStyleSubheadline);
            let small = system_font(sub.pointSize(), UIFontWeightRegular);
            assert_eq!(small.lineHeight(), sub.lineHeight());
        }
    }
}
