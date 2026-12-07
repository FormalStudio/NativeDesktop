//! `date_picker` as `UIDatePicker` (compact, wheels or the inline calendar) and `color_well` as
//! `UIColorWell`, which opens the system colour picker.

use std::cell::RefCell;
use std::rc::Rc;

use nd_components::{
    CivilDateTime, ColorChanged, ColorWellProps, DateChanged, DatePickerMode, DatePickerProps, DatePickerStyle,
};
use nd_core::Size;
use nd_ui::backend::Props;
use nd_ui::events::Synced;
use nd_ui::semantics::Probe;
use objc2::MainThreadOnly;
use objc2::rc::Retained;
use objc2_core_foundation::CGRect;
use objc2_foundation::{NSCalendar, NSCalendarUnit, NSDate, NSDateComponents};
use objc2_ui_kit::{UIColorWell, UIControlEvents, UIDatePicker, UIDatePickerMode, UIDatePickerStyle, UIView};

use super::{Ctx, FormControl, apply_common, fitting, on, props, set_accessibility_label};
use crate::look::Color;

/// `value` in the user's calendar and time zone.
fn ns_date(value: CivilDateTime) -> Option<Retained<NSDate>> {
    let comps = NSDateComponents::new();
    comps.setYear(value.year as isize);
    comps.setMonth(value.month.into());
    comps.setDay(value.day.into());
    comps.setHour(value.hour.into());
    comps.setMinute(value.minute.into());
    comps.setSecond(value.second.into());
    NSCalendar::currentCalendar().dateFromComponents(&comps)
}

fn civil(date: &NSDate) -> CivilDateTime {
    let units = NSCalendarUnit(
        NSCalendarUnit::Year.0
            | NSCalendarUnit::Month.0
            | NSCalendarUnit::Day.0
            | NSCalendarUnit::Hour.0
            | NSCalendarUnit::Minute.0
            | NSCalendarUnit::Second.0,
    );
    let c = NSCalendar::currentCalendar().components_fromDate(units, date);
    CivilDateTime {
        year: c.year() as i32,
        month: c.month() as u8,
        day: c.day() as u8,
        hour: c.hour() as u8,
        minute: c.minute() as u8,
        second: c.second() as u8,
    }
}

pub(crate) struct DateControl {
    picker: Retained<UIDatePicker>,
    props: DatePickerProps,
    state: Rc<RefCell<Synced<CivilDateTime>>>,
}

impl DateControl {
    pub fn new(cx: Ctx, props: &DatePickerProps) -> Self {
        let picker = UIDatePicker::initWithFrame(UIDatePicker::alloc(cx.mtm), CGRect::ZERO);
        let state: Rc<RefCell<Synced<CivilDateTime>>> = Rc::default();
        let reported = state.clone();
        on(&picker, UIControlEvents::ValueChanged, move |picker: &UIDatePicker| {
            let value = civil(&picker.date());
            reported.borrow_mut().report(value);
            cx.send(DateChanged { value });
        });
        let this = Self { picker, props: props.clone(), state };
        this.apply(None, props);
        this
    }

    fn apply(&self, old: Option<&DatePickerProps>, new: &DatePickerProps) {
        let p = &self.picker;
        apply_common(p, old.map(|o| o.enabled), new.enabled);
        set_accessibility_label(p, new.label.as_ref());
        p.setDatePickerMode(match new.mode {
            DatePickerMode::Date => UIDatePickerMode::Date,
            DatePickerMode::Time => UIDatePickerMode::Time,
            DatePickerMode::DateTime => UIDatePickerMode::DateAndTime,
        });
        p.setPreferredDatePickerStyle(match new.presentation {
            DatePickerStyle::Field => UIDatePickerStyle::Compact,
            DatePickerStyle::Stepper => UIDatePickerStyle::Wheels,
            DatePickerStyle::Graphical => UIDatePickerStyle::Inline,
        });
        p.setMinimumDate(new.min.and_then(ns_date).as_deref());
        p.setMaximumDate(new.max.and_then(ns_date).as_deref());
        self.state.borrow_mut().apply(&new.value, |v| {
            if let Some(date) = ns_date(*v) {
                p.setDate_animated(&date, false);
            }
            civil(&p.date())
        });
    }
}

impl FormControl for DateControl {
    fn view(&self) -> &UIView {
        &self.picker
    }

    fn update(&mut self, old: &Props, new: &Props) -> bool {
        let (old, new): (&DatePickerProps, &DatePickerProps) = (props(old), props(new));
        self.apply(Some(old), new);
        self.props = new.clone();
        true
    }

    fn measure(&self, width: Option<f32>) -> Size {
        fitting(&self.picker, width)
    }

    fn probe(&self, probe: &mut Probe) {
        let v = civil(&self.picker.date());
        probe.value =
            Some(format!("{:04}-{:02}-{:02}T{:02}:{:02}:{:02}", v.year, v.month, v.day, v.hour, v.minute, v.second));
    }
}

pub(crate) struct ColorWellControl {
    well: Retained<UIColorWell>,
    props: ColorWellProps,
    state: Rc<RefCell<Synced<Key>>>,
}

/// A colour as the slot compares it: 8 bits a channel, so a round trip through UIKit's
/// floating point lands on the same key.
type Key = (u32, u32, u32, u32);

fn key(c: nd_ui::prelude::Hsla) -> Key {
    let c = c.to_rgb();
    let q = |v: f32| (v.clamp(0., 1.) * 255.).round() as u32;
    (q(c.r), q(c.g), q(c.b), q(c.a))
}

impl ColorWellControl {
    pub fn new(cx: Ctx, props: &ColorWellProps) -> Self {
        let well = UIColorWell::initWithFrame(UIColorWell::alloc(cx.mtm), CGRect::ZERO);
        let state: Rc<RefCell<Synced<Key>>> = Rc::default();
        let reported = state.clone();
        on(&well, UIControlEvents::ValueChanged, move |well: &UIColorWell| {
            let Some(color) = well.selectedColor().and_then(|c| crate::system_colors::hsla(&c)) else { return };
            reported.borrow_mut().report(key(color));
            cx.send(ColorChanged { color });
        });
        let this = Self { well, props: props.clone(), state };
        this.apply(None, props);
        this
    }

    fn apply(&self, old: Option<&ColorWellProps>, new: &ColorWellProps) {
        let w = &self.well;
        apply_common(w, old.map(|o| o.enabled), new.enabled);
        set_accessibility_label(w, new.label.as_ref());
        w.setSupportsAlpha(new.alpha);
        self.state.borrow_mut().apply(&key(new.color), |k| {
            w.setSelectedColor(Some(&Color::from(new.color).ui_color()));
            *k
        });
    }
}

impl FormControl for ColorWellControl {
    fn view(&self) -> &UIView {
        &self.well
    }

    fn update(&mut self, old: &Props, new: &Props) -> bool {
        let (old, new): (&ColorWellProps, &ColorWellProps) = (props(old), props(new));
        self.apply(Some(old), new);
        self.props = new.clone();
        true
    }

    fn measure(&self, width: Option<f32>) -> Size {
        fitting(&self.well, width)
    }

    fn probe(&self, probe: &mut Probe) {
        probe.enabled = Some(self.well.isEnabled());
    }
}
