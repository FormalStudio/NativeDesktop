//! `text_field` as `UITextField` (secure entry for a secure field, `UISearchTextField` for a
//! search field) and `text_area` as `UITextView`. The window keeps a focused field above the
//! keyboard (`NdRootView` lays content out above the keyboard's layout guide).

use std::cell::RefCell;
use std::rc::Rc;

use nd_components::{FieldStyle, TextAreaProps, TextChanged, TextFieldProps, TextSubmitted};
use nd_core::Size;
use nd_ui::backend::Props;
use nd_ui::events::Synced;
use nd_ui::prelude::Hsla;
use nd_ui::semantics::Probe;
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::{DefinedClass, MainThreadOnly, define_class, msg_send};
use objc2_core_foundation::CGRect;
use objc2_foundation::{NSObject, NSObjectProtocol, NSString};
use objc2_ui_kit::{
    UIColor, UIContentSizeCategoryAdjusting, UIControlEvents, UIFont, UIFontTextStyleBody, UIReturnKeyType,
    UIScrollViewDelegate, UISearchTextField, UITextField, UITextFieldViewMode, UITextInputTraits, UITextView,
    UITextViewDelegate, UIView,
};

use super::{Ctx, FormControl, apply_common, fitting, on, props, set_accessibility_label};
use crate::look::Color;

fn text_of(field: &UITextField) -> String {
    field.text().map(|t| t.to_string()).unwrap_or_default()
}

pub(crate) struct TextFieldControl {
    field: Retained<UITextField>,
    props: TextFieldProps,
    state: Rc<RefCell<Synced<String>>>,
}

impl TextFieldControl {
    pub fn new(cx: Ctx, props: &TextFieldProps) -> Self {
        let mtm = cx.mtm;
        let field: Retained<UITextField> = match props.field {
            FieldStyle::Search => {
                Retained::into_super(UISearchTextField::initWithFrame(UISearchTextField::alloc(mtm), CGRect::ZERO))
            }
            FieldStyle::Plain | FieldStyle::Secure => {
                let field = UITextField::initWithFrame(UITextField::alloc(mtm), CGRect::ZERO);
                field.setBorderStyle(objc2_ui_kit::UITextBorderStyle::RoundedRect);
                field.setClearButtonMode(UITextFieldViewMode::WhileEditing);
                field
            }
        };
        field.setSecureTextEntry(props.field == FieldStyle::Secure);
        if props.field == FieldStyle::Search {
            field.setReturnKeyType(UIReturnKeyType::Search);
        }
        field.setAdjustsFontForContentSizeCategory(true);
        let state: Rc<RefCell<Synced<String>>> = Rc::default();
        let (reported, send) = (state.clone(), cx.clone());
        on(&field, UIControlEvents::EditingChanged, move |field: &UITextField| {
            let text = text_of(field);
            reported.borrow_mut().report(text.clone());
            send.send(TextChanged { text: text.into() });
        });
        on(&field, UIControlEvents::PrimaryActionTriggered, move |field: &UITextField| {
            cx.send(TextSubmitted { text: text_of(field).into() });
        });
        let this = Self { field, props: props.clone(), state };
        this.apply(None, props);
        this
    }

    fn apply(&self, old: Option<&TextFieldProps>, new: &TextFieldProps) {
        let f = &self.field;
        apply_common(f, old.map(|o| o.enabled && o.editable), new.enabled && new.editable);
        set_accessibility_label(f, new.label.as_ref());
        if old.is_none_or(|o| o.placeholder != new.placeholder) {
            f.setPlaceholder(new.placeholder.as_deref().map(NSString::from_str).as_deref());
        }
        if old.is_none_or(|o| o.style.text != new.style.text) {
            let body = UIFont::preferredFontForTextStyle(unsafe { UIFontTextStyleBody });
            let size = unsafe { body.pointSize() };
            f.setFont(Some(&crate::look::ui_font(&new.style, size).unwrap_or(body)));
            f.setTextColor(Some(&new.style.text.color.map_or_else(UIColor::labelColor, |c| Color::from(c).ui_color())));
        }
        self.state.borrow_mut().apply(&new.text.to_string(), |t| {
            f.setText(Some(&NSString::from_str(t)));
            text_of(f)
        });
    }
}

impl FormControl for TextFieldControl {
    fn view(&self) -> &UIView {
        &self.field
    }

    fn update(&mut self, old: &Props, new: &Props) -> bool {
        let (old, new): (&TextFieldProps, &TextFieldProps) = (props(old), props(new));
        if old.field != new.field {
            return false;
        }
        self.apply(Some(old), new);
        self.props = new.clone();
        true
    }

    fn measure(&self, width: Option<f32>) -> Size {
        // A field takes the width layout gives; its height is the font's line and the border.
        let size = fitting(&self.field, width);
        Size { width: size.width.max(width.unwrap_or(0.)), height: size.height }
    }

    fn probe(&self, probe: &mut Probe) {
        probe.enabled = Some(self.field.isEnabled());
        if self.props.field != FieldStyle::Secure {
            probe.value = Some(text_of(&self.field));
        }
    }

    fn set_accent(&self, accent: Option<Hsla>) {
        unsafe { self.field.setTintColor(accent.map(|c| Color::from(c).ui_color()).as_deref()) };
    }

    fn focused(&self) {
        self.field.becomeFirstResponder();
    }
}

pub struct AreaIvars {
    on_change: Box<dyn Fn(&UITextView)>,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements and this type does not implement Drop.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = AreaIvars]
    struct NdTextAreaDelegate;

    unsafe impl NSObjectProtocol for NdTextAreaDelegate {}

    unsafe impl UIScrollViewDelegate for NdTextAreaDelegate {}

    unsafe impl UITextViewDelegate for NdTextAreaDelegate {
        #[unsafe(method(textViewDidChange:))]
        fn text_view_did_change(&self, text_view: &UITextView) {
            (self.ivars().on_change)(text_view);
        }
    }
);

pub(crate) struct TextAreaControl {
    view: Retained<UITextView>,
    _delegate: Retained<NdTextAreaDelegate>,
    props: TextAreaProps,
    state: Rc<RefCell<Synced<String>>>,
}

impl TextAreaControl {
    pub fn new(cx: Ctx, props: &TextAreaProps) -> Self {
        let mtm = cx.mtm;
        let view = UITextView::initWithFrame_textContainer(UITextView::alloc(mtm), CGRect::ZERO, None);
        view.setAdjustsFontForContentSizeCategory(true);
        let state: Rc<RefCell<Synced<String>>> = Rc::default();
        let reported = state.clone();
        let delegate = NdTextAreaDelegate::alloc(mtm).set_ivars(AreaIvars {
            on_change: Box::new(move |view| {
                let text = view.text().to_string();
                reported.borrow_mut().report(text.clone());
                cx.send(TextChanged { text: text.into() });
            }),
        });
        let delegate: Retained<NdTextAreaDelegate> = unsafe { msg_send![super(delegate), init] };
        unsafe { view.setDelegate(Some(ProtocolObject::from_ref(&*delegate))) };
        let this = Self { view, _delegate: delegate, props: props.clone(), state };
        this.apply(None, props);
        this
    }

    fn apply(&self, old: Option<&TextAreaProps>, new: &TextAreaProps) {
        let v = &self.view;
        v.setEditable(new.editable && new.enabled);
        set_accessibility_label(v, new.label.as_ref());
        if old.is_none_or(|o| o.style.text != new.style.text) {
            let body = UIFont::preferredFontForTextStyle(unsafe { UIFontTextStyleBody });
            let size = unsafe { body.pointSize() };
            v.setFont(Some(&crate::look::ui_font(&new.style, size).unwrap_or(body)));
        }
        if new.borderless {
            v.setBackgroundColor(Some(&UIColor::clearColor()));
        } else {
            v.setBackgroundColor(Some(&UIColor::secondarySystemBackgroundColor()));
            v.layer().setCornerRadius(10.);
        }
        self.state.borrow_mut().apply(&new.text.to_string(), |t| {
            v.setText(Some(&NSString::from_str(t)));
            v.text().to_string()
        });
    }
}

impl FormControl for TextAreaControl {
    fn view(&self) -> &UIView {
        &self.view
    }

    fn update(&mut self, old: &Props, new: &Props) -> bool {
        let (old, new): (&TextAreaProps, &TextAreaProps) = (props(old), props(new));
        self.apply(Some(old), new);
        self.props = new.clone();
        true
    }

    fn measure(&self, width: Option<f32>) -> Size {
        let size = fitting(&self.view, width);
        let line = self.view.font().map_or(17., |f| unsafe { f.lineHeight() }) as f32;
        let min = line * f32::from(self.props.min_lines.max(1));
        let max = self.props.max_lines.map_or(f32::MAX, |n| line * f32::from(n) + 16.);
        Size { width: size.width.max(width.unwrap_or(0.)), height: size.height.max(min).min(max) }
    }

    fn probe(&self, probe: &mut Probe) {
        probe.value = Some(self.view.text().to_string());
    }

    fn focused(&self) {
        self.view.becomeFirstResponder();
    }
}
