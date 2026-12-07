//! Display controls: `label` as a `UILabel` in its Dynamic Type text style, `link` as a plain
//! `UIButton` in the tint colour, `progress` as `UIProgressView` or `UIActivityIndicatorView`.
//! iOS has no determinate ring: a circular progress with a value is the bar.

use std::cell::RefCell;
use std::ptr::NonNull;
use std::rc::Rc;

use block2::RcBlock;
use nd_components::{LabelProps, LabelTone, LinkActivated, LinkProps, ProgressProps, ProgressStyle, TextStyle};
use nd_core::Size;
use nd_ui::backend::Props;
use nd_ui::prelude::Hsla;
use nd_ui::semantics::Probe;
use objc2::MainThreadOnly;
use objc2::rc::Retained;
use objc2_foundation::NSString;
use objc2_ui_kit::{
    NSLineBreakMode, UIAction, UIActivityIndicatorView, UIActivityIndicatorViewStyle, UIButton, UIButtonConfiguration,
    UIColor, UIContentSizeCategoryAdjusting, UIFont, UIFontTextStyle, UILabel, UIProgressView, UIProgressViewStyle,
    UIView,
};

use super::{Ctx, FormControl, fitting, props, set_accessibility_label};
use crate::look::Color;

fn text_style(style: TextStyle) -> &'static UIFontTextStyle {
    use objc2_ui_kit::*;
    unsafe {
        match style {
            TextStyle::LargeTitle => UIFontTextStyleLargeTitle,
            TextStyle::Title1 => UIFontTextStyleTitle1,
            TextStyle::Title2 => UIFontTextStyleTitle2,
            TextStyle::Title3 => UIFontTextStyleTitle3,
            TextStyle::Headline => UIFontTextStyleHeadline,
            TextStyle::Subheadline => UIFontTextStyleSubheadline,
            TextStyle::Body => UIFontTextStyleBody,
            TextStyle::Callout => UIFontTextStyleCallout,
            TextStyle::Footnote => UIFontTextStyleFootnote,
            TextStyle::Caption1 => UIFontTextStyleCaption1,
            TextStyle::Caption2 => UIFontTextStyleCaption2,
        }
    }
}

fn tone_color(tone: LabelTone) -> Retained<UIColor> {
    match tone {
        LabelTone::Primary => UIColor::labelColor(),
        LabelTone::Secondary => UIColor::secondaryLabelColor(),
        LabelTone::Danger => UIColor::systemRedColor(),
    }
}

pub(crate) struct LabelControl {
    label: Retained<UILabel>,
    props: LabelProps,
}

impl LabelControl {
    pub fn new(cx: Ctx, props: &LabelProps) -> Self {
        let label = UILabel::new(cx.mtm);
        label.setAdjustsFontForContentSizeCategory(true);
        let this = Self { label, props: props.clone() };
        this.apply(props);
        this
    }

    fn apply(&self, p: &LabelProps) {
        let l = &self.label;
        l.setText(Some(&NSString::from_str(&p.text)));
        let base = UIFont::preferredFontForTextStyle(text_style(p.text_style));
        let size = unsafe { base.pointSize() };
        unsafe { l.setFont(Some(&crate::look::ui_font(&p.style, size).unwrap_or(base))) };
        let color = p.style.text.color.map_or_else(|| tone_color(p.tone), |c| Color::from(c).ui_color());
        unsafe { l.setTextColor(Some(&color)) };
        if p.wraps {
            l.setNumberOfLines(p.max_lines.map_or(0, |n| n as isize));
            l.setLineBreakMode(NSLineBreakMode::ByWordWrapping);
        } else {
            l.setNumberOfLines(1);
            l.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        }
        l.setEnabled(p.enabled);
    }
}

impl FormControl for LabelControl {
    fn view(&self) -> &UIView {
        &self.label
    }

    fn update(&mut self, _old: &Props, new: &Props) -> bool {
        let new: &LabelProps = props(new);
        self.apply(new);
        self.props = new.clone();
        true
    }

    fn measure(&self, width: Option<f32>) -> Size {
        fitting(&self.label, width)
    }

    fn probe(&self, probe: &mut Probe) {
        probe.value = Some(self.props.text.to_string());
    }
}

pub(crate) struct LinkControl {
    button: Retained<UIButton>,
    props: Rc<RefCell<LinkProps>>,
}

impl LinkControl {
    pub fn new(cx: Ctx, props: &LinkProps) -> Self {
        let mtm = cx.mtm;
        let shared = Rc::new(RefCell::new(props.clone()));
        let current = shared.clone();
        let handler = RcBlock::new(move |_: NonNull<UIAction>| {
            let p = current.borrow();
            if p.open_external
                && let Some(url) = p.url.as_deref()
            {
                crate::rich::open(url);
            }
            cx.send(LinkActivated { url: p.url.clone() });
        });
        let action = unsafe { UIAction::actionWithHandler(RcBlock::as_ptr(&handler), mtm) };
        let button = UIButton::buttonWithConfiguration_primaryAction(
            &UIButtonConfiguration::plainButtonConfiguration(mtm),
            Some(&action),
        );
        let this = Self { button, props: shared };
        this.apply(props);
        this
    }

    fn apply(&self, p: &LinkProps) {
        let mtm = objc2_foundation::MainThreadMarker::from(&*self.button);
        let config = UIButtonConfiguration::plainButtonConfiguration(mtm);
        config.setTitle(Some(&NSString::from_str(&p.title)));
        // A link sits in running text: no button padding around its title.
        config.setContentInsets(objc2_ui_kit::NSDirectionalEdgeInsets {
            top: 0.,
            leading: 0.,
            bottom: 0.,
            trailing: 0.,
        });
        if let Some(color) = p.style.text.color {
            config.setBaseForegroundColor(Some(&Color::from(color).ui_color()));
        }
        self.button.setConfiguration(Some(&config));
        self.button.setEnabled(p.enabled);
    }
}

impl FormControl for LinkControl {
    fn view(&self) -> &UIView {
        &self.button
    }

    fn update(&mut self, _old: &Props, new: &Props) -> bool {
        let new: &LinkProps = props(new);
        self.apply(new);
        *self.props.borrow_mut() = new.clone();
        true
    }

    fn measure(&self, width: Option<f32>) -> Size {
        fitting(&self.button, width)
    }

    fn set_accent(&self, accent: Option<Hsla>) {
        unsafe { self.button.setTintColor(accent.map(|c| Color::from(c).ui_color()).as_deref()) };
    }
}

enum Indicator {
    Bar(Retained<UIProgressView>),
    Spinner(Retained<UIActivityIndicatorView>),
}

pub(crate) struct ProgressControl {
    indicator: Indicator,
    props: ProgressProps,
}

fn spins(p: &ProgressProps) -> bool {
    p.presentation == ProgressStyle::Spinner || p.value.is_none()
}

impl ProgressControl {
    pub fn new(cx: Ctx, props: &ProgressProps) -> Self {
        let mtm = cx.mtm;
        let indicator = if spins(props) {
            let spinner = UIActivityIndicatorView::initWithActivityIndicatorStyle(
                UIActivityIndicatorView::alloc(mtm),
                UIActivityIndicatorViewStyle::Medium,
            );
            spinner.setHidesWhenStopped(false);
            spinner.startAnimating();
            Indicator::Spinner(spinner)
        } else {
            Indicator::Bar(UIProgressView::initWithProgressViewStyle(
                UIProgressView::alloc(mtm),
                UIProgressViewStyle::Default,
            ))
        };
        let this = Self { indicator, props: props.clone() };
        this.apply(props);
        this
    }

    fn apply(&self, p: &ProgressProps) {
        set_accessibility_label(self.view(), p.label.as_ref());
        if let (Indicator::Bar(bar), Some(value)) = (&self.indicator, p.value) {
            bar.setProgress_animated(value.clamp(0., 1.), false);
        }
    }
}

impl FormControl for ProgressControl {
    fn view(&self) -> &UIView {
        match &self.indicator {
            Indicator::Bar(b) => b,
            Indicator::Spinner(s) => s,
        }
    }

    fn update(&mut self, old: &Props, new: &Props) -> bool {
        let (old, new): (&ProgressProps, &ProgressProps) = (props(old), props(new));
        if spins(old) != spins(new) {
            return false;
        }
        self.apply(new);
        self.props = new.clone();
        true
    }

    fn measure(&self, width: Option<f32>) -> Size {
        fitting(self.view(), width)
    }

    fn probe(&self, probe: &mut Probe) {
        probe.value = self.props.value.map(|v| v.to_string());
    }

    fn set_accent(&self, accent: Option<Hsla>) {
        if let Indicator::Bar(bar) = &self.indicator {
            bar.setProgressTintColor(accent.map(|c| Color::from(c).ui_color()).as_deref());
        }
    }
}
