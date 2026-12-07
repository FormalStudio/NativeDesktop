//! `icon` on its own: a `UIImageView` showing the icon's SF Symbol (or its drawn Lucide shape),
//! scaled into the node's square and tinted with the element's text colour or the theme's
//! secondary text.

use nd_components::{IconKind, IconProps};
use nd_core::Size;
use nd_theme::Theme;
use objc2::MainThreadOnly;
use objc2::rc::Retained;
use objc2_ui_kit::{UIImageView, UIView, UIViewContentMode};

use crate::custom::{CustomCx, CustomNative, CustomPaint, CustomWidget};
use crate::look::Color;

pub(crate) fn register() {
    crate::custom::register::<IconKind>(IconWidget);
}

struct IconWidget;

impl CustomWidget for IconWidget {
    fn create(&self, cx: &CustomCx<'_>) -> Box<dyn CustomNative> {
        let view = UIImageView::initWithImage(UIImageView::alloc(cx.mtm()), None);
        view.setContentMode(UIViewContentMode::ScaleAspectFit);
        // A mark, not a control: touches go to whatever it sits on, as a label's would.
        view.setUserInteractionEnabled(false);
        let mut native = IconNative { view, props: props(cx).clone(), theme: cx.theme().clone() };
        native.apply(true);
        Box::new(native)
    }
}

fn props<'a>(cx: &'a CustomCx<'_>) -> &'a IconProps {
    cx.props().downcast_ref::<IconProps>().expect("icon node needs IconProps")
}

struct IconNative {
    view: Retained<UIImageView>,
    props: IconProps,
    theme: Theme,
}

impl IconNative {
    fn tint(&self) -> nd_ui::prelude::Hsla {
        self.props.style.text.color.unwrap_or(self.theme.text.secondary)
    }

    fn apply(&mut self, image: bool) {
        if image {
            self.view.setImage(crate::icons::symbol(self.props.icon.lucide()).as_deref());
        }
        unsafe { self.view.setTintColor(Some(&Color::from(self.tint()).ui_color())) };
        self.view.setAlpha(if self.props.enabled { 1. } else { 0.4 });
    }
}

impl CustomNative for IconNative {
    fn view(&self) -> &UIView {
        &self.view
    }

    fn update(&mut self, cx: &CustomCx<'_>) {
        let new = props(cx).clone();
        let image = new.icon != self.props.icon;
        self.props = new;
        self.apply(image);
    }

    fn set_theme(&mut self, theme: &Theme) {
        self.theme = theme.clone();
        self.apply(false);
    }

    fn measure(&self, _width: Option<f32>) -> Size {
        Size { width: self.props.size, height: self.props.size }
    }

    fn paints(&self) -> Vec<CustomPaint> {
        vec![CustomPaint {
            label: format!("icon {}", self.props.icon.lucide()),
            color: self.tint(),
            under: Vec::new(),
            text: None,
        }]
    }
}
