//! `combo_box` as a `UITextField` whose trailing chevron button opens a `UIMenu` of the
//! suggestions, the iOS stand-in for `NSComboBox`'s pop-up list. Picking one fills the field and
//! reports [`TextChanged`] and [`SelectChanged`]. With `completes`, typing a suggestion's start
//! fills in the rest, selected, so the next key replaces it.

use std::cell::{Cell, RefCell};
use std::ptr::NonNull;
use std::rc::Rc;

use block2::RcBlock;
use nd_components::{ComboBoxProps, SelectChanged, TextChanged, TextSubmitted};
use nd_core::Size;
use nd_ui::backend::Props;
use nd_ui::events::Synced;
use nd_ui::prelude::Hsla;
use nd_ui::semantics::Probe;
use objc2::MainThreadOnly;
use objc2::rc::{Retained, Weak};
use objc2_core_foundation::CGRect;
use objc2_foundation::{NSArray, NSString};
use objc2_ui_kit::{
    UIAction, UIButton, UIButtonConfiguration, UIColor, UIContentSizeCategoryAdjusting, UIControlEvents, UIFont,
    UIFontTextStyleBody, UIImage, UIMenu, UIMenuElement, UIMenuElementState, UITextBorderStyle, UITextField,
    UITextFieldViewMode, UITextInput, UIView,
};

use super::{Ctx, FormControl, apply_common, fitting, on, props, set_accessibility_label};
use crate::look::Color;

fn text_of(field: &UITextField) -> String {
    field.text().map(|t| t.to_string()).unwrap_or_default()
}

fn utf16(s: &str) -> isize {
    s.encode_utf16().count() as isize
}

pub(crate) struct ComboBoxControl {
    field: Retained<UITextField>,
    button: Retained<UIButton>,
    props: Rc<RefCell<ComboBoxProps>>,
    state: Rc<RefCell<Synced<String>>>,
    cx: Ctx,
}

impl ComboBoxControl {
    pub fn new(cx: Ctx, props: &ComboBoxProps) -> Self {
        let mtm = cx.mtm;
        let field = UITextField::initWithFrame(UITextField::alloc(mtm), CGRect::ZERO);
        field.setBorderStyle(UITextBorderStyle::RoundedRect);
        field.setAdjustsFontForContentSizeCategory(true);
        let config = UIButtonConfiguration::plainButtonConfiguration(mtm);
        config.setImage(UIImage::systemImageNamed(&NSString::from_str("chevron.down")).as_deref());
        let button = UIButton::buttonWithConfiguration_primaryAction(&config, None);
        button.setShowsMenuAsPrimaryAction(true);
        field.setRightView(Some(&button));
        field.setRightViewMode(UITextFieldViewMode::Always);
        let state: Rc<RefCell<Synced<String>>> = Rc::default();
        let shared = Rc::new(RefCell::new(props.clone()));
        // Text the field held before the last edit: a completion only follows typing forward.
        let before = Rc::new(Cell::new(0isize));
        let (reported, send, shared2) = (state.clone(), cx.clone(), shared.clone());
        on(&field, UIControlEvents::EditingChanged, move |field: &UITextField| {
            let typed = text_of(field);
            let grew = utf16(&typed) > before.get();
            before.set(utf16(&typed));
            if grew && shared2.borrow().completes {
                complete(field, &typed, &shared2.borrow().options);
            }
            let text = text_of(field);
            reported.borrow_mut().report(text.clone());
            send.send(TextChanged { text: text.into() });
        });
        let submit = cx.clone();
        on(&field, UIControlEvents::PrimaryActionTriggered, move |field: &UITextField| {
            submit.send(TextSubmitted { text: text_of(field).into() });
        });
        let this = Self { field, button, props: shared, state, cx };
        this.apply(None, props);
        this
    }

    fn apply(&self, old: Option<&ComboBoxProps>, new: &ComboBoxProps) {
        let f = &self.field;
        apply_common(f, old.map(|o| o.enabled && o.editable), new.enabled && new.editable);
        self.button.setEnabled(new.enabled);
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
        if old.is_none_or(|o| o.options != new.options || o.text != new.text) {
            self.button.setMenu(Some(&self.menu(new)));
        }
        self.button.setHidden(new.options.is_empty());
    }

    /// The suggestions, the one matching the text checked.
    fn menu(&self, props: &ComboBoxProps) -> Retained<UIMenu> {
        let mtm = self.cx.mtm;
        let field = Weak::from_retained(&self.field);
        let actions: Vec<Retained<UIMenuElement>> = props
            .options
            .iter()
            .enumerate()
            .map(|(index, option)| {
                let (field, state, cx, text) = (field.clone(), self.state.clone(), self.cx.clone(), option.clone());
                let handler = RcBlock::new(move |_: NonNull<UIAction>| {
                    if let Some(field) = field.load() {
                        field.setText(Some(&NSString::from_str(&text)));
                    }
                    state.borrow_mut().report(text.to_string());
                    cx.send(TextChanged { text: text.clone() });
                    cx.send(SelectChanged { index });
                });
                let action = unsafe {
                    UIAction::actionWithTitle_image_identifier_handler(
                        &NSString::from_str(option),
                        None,
                        None,
                        RcBlock::as_ptr(&handler),
                        mtm,
                    )
                };
                if *option == props.text {
                    action.setState(UIMenuElementState::On);
                }
                Retained::into_super(action)
            })
            .collect();
        UIMenu::menuWithTitle_children(&NSString::new(), &NSArray::from_retained_slice(&actions), mtm)
    }
}

/// Fills in the first suggestion `typed` starts (ignoring case), selecting what it added.
fn complete(field: &UITextField, typed: &str, options: &[nd_ui::prelude::SharedString]) {
    if typed.is_empty() {
        return;
    }
    let lower = typed.to_lowercase();
    let Some(option) = options.iter().find(|o| o.to_lowercase().starts_with(&lower) && o.len() > typed.len()) else {
        return;
    };
    let Some(rest) = option.get(typed.len()..) else { return };
    let full = format!("{typed}{rest}");
    field.setText(Some(&NSString::from_str(&full)));
    let start = field.beginningOfDocument();
    let from = field.positionFromPosition_offset(&start, utf16(typed));
    let to = field.positionFromPosition_offset(&start, utf16(&full));
    if let (Some(from), Some(to)) = (from, to) {
        field.setSelectedTextRange(field.textRangeFromPosition_toPosition(&from, &to).as_deref());
    }
}

impl FormControl for ComboBoxControl {
    fn view(&self) -> &UIView {
        &self.field
    }

    fn update(&mut self, old: &Props, new: &Props) -> bool {
        let (old, new): (&ComboBoxProps, &ComboBoxProps) = (props(old), props(new));
        self.apply(Some(old), new);
        *self.props.borrow_mut() = new.clone();
        true
    }

    fn measure(&self, width: Option<f32>) -> Size {
        let size = fitting(&self.field, width);
        Size { width: size.width.max(width.unwrap_or(0.)), height: size.height }
    }

    fn probe(&self, probe: &mut Probe) {
        probe.enabled = Some(self.field.isEnabled());
        probe.value = Some(text_of(&self.field));
    }

    fn set_accent(&self, accent: Option<Hsla>) {
        let tint = accent.map(|c| Color::from(c).ui_color());
        unsafe { self.field.setTintColor(tint.as_deref()) };
        unsafe { self.button.setTintColor(tint.as_deref()) };
    }

    fn focused(&self) {
        self.field.becomeFirstResponder();
    }
}
