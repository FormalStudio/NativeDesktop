//! `select`, `segmented` and `radio_group`. Segments are a `UISegmentedControl`; every other
//! mapping is iOS's pop-up button, a `UIButton` showing its `UIMenu` as its primary action with
//! the chosen option as its title (`changesSelectionAsPrimaryAction`). iOS has no radio group.

use std::cell::RefCell;
use std::ptr::NonNull;
use std::rc::Rc;

use block2::RcBlock;
use nd_components::{Mapping, SelectChanged, SelectProps};
use nd_core::Size;
use nd_ui::backend::Props;
use nd_ui::events::Synced;
use nd_ui::semantics::Probe;
use objc2::MainThreadOnly;
use objc2::rc::Retained;
use objc2_foundation::{MainThreadMarker, NSArray, NSString};
use objc2_ui_kit::{
    UIAction, UIButton, UIButtonConfiguration, UIControlEvents, UIMenu, UIMenuElement, UIMenuElementState,
    UISegmentedControl, UIView,
};

use super::{Ctx, FormControl, apply_common, fitting, on, props, set_accessibility_label};

fn segmented(props: &SelectProps) -> bool {
    props.mapping == Mapping::Segmented
}

enum Native {
    Segments(Retained<UISegmentedControl>),
    Menu(Retained<UIButton>),
}

pub(crate) struct SelectControl {
    native: Native,
    props: SelectProps,
    state: Rc<RefCell<Synced<usize>>>,
    cx: Ctx,
}

impl SelectControl {
    pub fn new(cx: Ctx, props: &SelectProps) -> Self {
        let mtm = cx.mtm;
        let state: Rc<RefCell<Synced<usize>>> = Rc::default();
        let native = if segmented(props) {
            let control =
                UISegmentedControl::initWithFrame(UISegmentedControl::alloc(mtm), objc2_core_foundation::CGRect::ZERO);
            for (i, option) in props.options.iter().enumerate() {
                let icon = props.icons.get(i).copied().flatten().and_then(|icon| crate::icons::symbol(icon.lucide()));
                match icon {
                    Some(image) => control.insertSegmentWithImage_atIndex_animated(Some(&image), i, false),
                    None => {
                        control.insertSegmentWithTitle_atIndex_animated(Some(&NSString::from_str(option)), i, false)
                    }
                }
            }
            let (reported, send) = (state.clone(), cx.clone());
            on(&control, UIControlEvents::ValueChanged, move |c: &UISegmentedControl| {
                let Ok(index) = usize::try_from(c.selectedSegmentIndex()) else { return };
                reported.borrow_mut().report(index);
                send.send(SelectChanged { index });
            });
            Native::Segments(control)
        } else {
            let config = UIButtonConfiguration::grayButtonConfiguration(mtm);
            let button = UIButton::buttonWithConfiguration_primaryAction(&config, None);
            button.setShowsMenuAsPrimaryAction(true);
            button.setChangesSelectionAsPrimaryAction(true);
            Native::Menu(button)
        };
        let this = Self { native, props: props.clone(), state, cx };
        this.apply(None, props);
        this
    }

    /// The pop-up's menu, the option at `selected` checked.
    fn menu(&self, mtm: MainThreadMarker, props: &SelectProps, selected: usize) -> Retained<UIMenu> {
        let items: Vec<Retained<UIMenuElement>> = props
            .options
            .iter()
            .enumerate()
            .map(|(index, option)| {
                let (reported, send) = (self.state.clone(), self.cx.clone());
                let handler = RcBlock::new(move |_: NonNull<UIAction>| {
                    reported.borrow_mut().report(index);
                    send.send(SelectChanged { index });
                });
                let image =
                    props.icons.get(index).copied().flatten().and_then(|icon| crate::icons::symbol(icon.lucide()));
                let action = unsafe {
                    UIAction::actionWithTitle_image_identifier_handler(
                        &NSString::from_str(option),
                        image.as_deref(),
                        None,
                        RcBlock::as_ptr(&handler),
                        mtm,
                    )
                };
                if index == selected {
                    action.setState(UIMenuElementState::On);
                }
                Retained::into_super(action)
            })
            .collect();
        UIMenu::menuWithTitle_children(&NSString::new(), &NSArray::from_retained_slice(&items), mtm)
    }

    fn apply(&self, old: Option<&SelectProps>, new: &SelectProps) {
        let mtm = self.cx.mtm;
        match &self.native {
            Native::Segments(control) => {
                apply_common(control, old.map(|o| o.enabled), new.enabled);
                set_accessibility_label(control, new.label.as_ref());
                self.state.borrow_mut().apply(&new.selected, |i| {
                    control.setSelectedSegmentIndex(*i as isize);
                    usize::try_from(control.selectedSegmentIndex()).unwrap_or(*i)
                });
            }
            Native::Menu(button) => {
                apply_common(button, old.map(|o| o.enabled), new.enabled);
                set_accessibility_label(button, new.label.as_ref());
                let mut rebuild = old.is_none_or(|o| o.options != new.options || o.icons != new.icons);
                self.state.borrow_mut().apply(&new.selected, |i| {
                    rebuild = true;
                    *i
                });
                if rebuild {
                    button.setMenu(Some(&self.menu(mtm, new, new.selected)));
                }
            }
        }
    }
}

impl FormControl for SelectControl {
    fn view(&self) -> &UIView {
        match &self.native {
            Native::Segments(c) => c,
            Native::Menu(b) => b,
        }
    }

    fn update(&mut self, old: &Props, new: &Props) -> bool {
        let (old, new): (&SelectProps, &SelectProps) = (props(old), props(new));
        // Segments are inserted once; a new set or a new mapping builds a fresh control.
        if segmented(old) != segmented(new)
            || (segmented(new) && (old.options != new.options || old.icons != new.icons))
        {
            return false;
        }
        self.apply(Some(old), new);
        self.props = new.clone();
        true
    }

    fn measure(&self, width: Option<f32>) -> Size {
        fitting(self.view(), width)
    }

    fn probe(&self, probe: &mut Probe) {
        let index = self.state.borrow().value().copied().unwrap_or(self.props.selected);
        probe.value = self.props.options.get(index).map(|o| o.to_string());
    }
}
