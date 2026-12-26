//! `form()` on AppKit: a SwiftUI `Form` in the grouped style from `NDSwift` (`Form.swift`),
//! whose rows hold the rows' nd controls. The Swift functions are looked up at runtime, since
//! only apps that run `nd::build::app()` link `NDSwift`; without them the form is an
//! `NSGridView` of label and control columns, the plain AppKit settings layout.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::{CString, c_char, c_void};
use std::rc::Rc;
use std::sync::OnceLock;

use nd_components::form::RowAction;
use nd_components::{FormProps, FormRowProps, FormSectionProps, RowSlot};
use nd_core::NodeId;
use nd_ui::events::Emit;
use nd_ui::semantics::{SemanticAction, WidgetSemantics};
use objc2::rc::Retained;
use objc2_app_kit::{
    NSAccessibility, NSAutoresizingMaskOptions, NSBezelStyle, NSButton, NSButtonType, NSColor, NSFont,
    NSGridCellPlacement, NSGridView, NSStackView, NSTextAlignment, NSTextField, NSView,
};
use objc2_foundation::{MainThreadMarker, NSArray, NSRange, NSString};

use crate::events::Wake;
use crate::forms::NdControlTarget;

type Create = unsafe extern "C" fn() -> *mut c_void;
type Set = unsafe extern "C" fn(*mut c_void, *const c_char);
type SetSlot = unsafe extern "C" fn(*mut c_void, i64, *mut c_void, f64, f64);
type Pressed = unsafe extern "C" fn(*mut c_void, i64);
type OnPress = unsafe extern "C" fn(*mut c_void, *mut c_void, Option<Pressed>);

struct Swift {
    create: Create,
    set: Set,
    set_slot: SetSlot,
    on_press: OnPress,
}

unsafe extern "C" {
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
}

/// `RTLD_DEFAULT` from `<dlfcn.h>`: search every image loaded in the process.
const RTLD_DEFAULT: *mut c_void = -2isize as *mut c_void;

fn swift() -> Option<&'static Swift> {
    static SWIFT: OnceLock<Option<Swift>> = OnceLock::new();
    SWIFT
        .get_or_init(|| {
            let find = |name: &str| {
                let name = CString::new(name).expect("symbol name");
                let ptr = unsafe { dlsym(RTLD_DEFAULT, name.as_ptr()) };
                (!ptr.is_null()).then_some(ptr)
            };
            let (create, set) = (find("nd_swift_form_create")?, find("nd_swift_form_set")?);
            let (set_slot, on_press) = (find("nd_swift_form_set_slot")?, find("nd_swift_form_on_press")?);
            // SAFETY: the symbols are NDSwift's `@_cdecl` functions with these signatures.
            unsafe {
                Some(Swift {
                    create: std::mem::transmute::<*mut c_void, Create>(create),
                    set: std::mem::transmute::<*mut c_void, Set>(set),
                    set_slot: std::mem::transmute::<*mut c_void, SetSlot>(set_slot),
                    on_press: std::mem::transmute::<*mut c_void, OnPress>(on_press),
                })
            }
        })
        .as_ref()
}

/// A view a row shows, and the width and height its style sets, zero where it sets none.
pub(crate) struct SlotSpec {
    pub node: NodeId,
    pub view: Retained<NSView>,
    pub size: (f64, f64),
}

/// One row as the backend assembles it: its node, props and what is in it.
pub(crate) struct RowSpec {
    pub node: NodeId,
    pub props: FormRowProps,
    pub control: Option<SlotSpec>,
    pub leading: Option<SlotSpec>,
    pub accessory: Option<SlotSpec>,
    /// The rows an expander shows under this one, its header.
    pub rows: Vec<RowSpec>,
    pub emit: Emit,
}

/// What a form row holds: its control, and the [`nd_components::RowSlotProps`] beside its label.
#[derive(Clone, Copy, Default)]
pub(crate) struct RowParts {
    pub control: Option<NodeId>,
    pub leading: Option<NodeId>,
    pub accessory: Option<NodeId>,
}

impl RowParts {
    /// Where the row keeps a child: one in `slot`, or its control.
    pub fn part(&mut self, slot: Option<RowSlot>) -> &mut Option<NodeId> {
        match slot {
            Some(RowSlot::Leading) => &mut self.leading,
            Some(RowSlot::Accessory) => &mut self.accessory,
            None => &mut self.control,
        }
    }
}

pub(crate) struct SectionSpec {
    pub node: NodeId,
    pub props: FormSectionProps,
    pub rows: Vec<RowSpec>,
}

fn json(form: &FormProps, sections: &[SectionSpec]) -> String {
    let sections: Vec<serde_json::Value> = sections
        .iter()
        .map(|s| {
            serde_json::json!({
                "id": s.node.0,
                "title": s.props.title.as_deref(),
                "footer": s.props.footer.as_deref(),
                "rows": s.rows.iter().map(row_json).collect::<Vec<_>>(),
            })
        })
        .collect();
    serde_json::json!({
        "title": form.title.as_deref(),
        "pinned": form.title_pinned,
        "width": form.width.map(|w| w.as_f32()),
        "fades": form.fade_edges,
        "sections": sections,
    })
    .to_string()
}

fn row_json(row: &RowSpec) -> serde_json::Value {
    let id = |slot: &Option<SlotSpec>| slot.as_ref().map(|s| s.node.0);
    serde_json::json!({
        "id": row.node.0,
        "label": &*row.props.label,
        "help": row.props.help.as_deref(),
        "value": row.props.value.as_deref(),
        "enabled": row.props.enabled,
        "activates": row.props.action == RowAction::Activate,
        "expanded": match row.props.action {
            RowAction::Expand(open) => Some(open),
            _ => None,
        },
        "control": id(&row.control),
        "leading": id(&row.leading),
        "accessory": id(&row.accessory),
        "rows": row.rows.iter().map(row_json).collect::<Vec<_>>(),
    })
}

/// Every row, those in expanders too.
fn all_rows<'a>(rows: &'a [RowSpec], out: &mut Vec<&'a RowSpec>) {
    for row in rows {
        out.push(row);
        all_rows(&row.rows, out);
    }
}

/// What pressing each row reports, by its node.
struct Presses {
    rows: RefCell<HashMap<i64, (Emit, FormRowProps)>>,
    wake: Wake,
}

impl Presses {
    fn press(&self, row: i64) {
        let Some((emit, props)) = self.rows.borrow().get(&row).cloned() else { return };
        if let Some(Ok(event)) = props.respond(&SemanticAction::Click) {
            emit.emit_boxed(event);
        }
        self.wake.wake();
    }
}

/// SwiftUI's report of a pressed row.
///
/// # Safety
/// `context` is the [`Presses`] of a form that is not dropped, which takes this callback back.
unsafe extern "C" fn pressed(context: *mut c_void, row: i64) {
    let presses = unsafe { &*context.cast::<Presses>() };
    presses.press(row);
}

enum Body {
    Swift(Retained<NSView>),
    Grid(Option<Retained<NSGridView>>, Vec<Retained<NdControlTarget>>),
}

pub(crate) struct FormNative {
    pub outer: Retained<NSView>,
    body: Body,
    presses: Rc<Presses>,
    pub sections: Vec<NodeId>,
    pub props: FormProps,
}

fn fill(view: &NSView, parent: &NSView) {
    view.setFrame(parent.bounds());
    view.setAutoresizingMask(
        NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable,
    );
    parent.addSubview(view);
}

fn slot_view(slot: &Option<SlotSpec>) -> Option<Retained<NSView>> {
    let slot = slot.as_ref()?;
    slot.view.removeFromSuperview();
    // A view of nd's own has no size for Auto Layout but the one nd laid it out at.
    if slot.view.fittingSize().width <= 0. {
        slot.view.widthAnchor().constraintEqualToConstant(slot.size.0).setActive(true);
        slot.view.heightAnchor().constraintEqualToConstant(slot.size.1).setActive(true);
    }
    Some(slot.view.clone())
}

/// One cell of the grid: its views in a row, or the only one there is.
fn line<const N: usize>(mtm: MainThreadMarker, views: [Option<Retained<NSView>>; N]) -> Retained<NSView> {
    let mut views: Vec<_> = views.into_iter().flatten().collect();
    if views.len() < 2 {
        return views.pop().unwrap_or_else(|| NSView::new(mtm));
    }
    Retained::into_super(NSStackView::stackViewWithViews(&NSArray::from_retained_slice(&views), mtm))
}

/// The button a row that is one has in the grid, which cannot take a press on a whole row.
fn press_button(
    mtm: MainThreadMarker,
    row: &RowSpec,
    presses: &Rc<Presses>,
) -> (Retained<NSButton>, Retained<NdControlTarget>) {
    let (id, presses) = (row.node.0 as i64, presses.clone());
    let target = NdControlTarget::new(mtm, move |_| presses.press(id));
    let button = NSButton::new(mtm);
    button.setTitle(&NSString::new());
    if let RowAction::Expand(open) = row.props.action {
        button.setButtonType(NSButtonType::PushOnPushOff);
        button.setBezelStyle(NSBezelStyle::Disclosure);
        button.setState(isize::from(open));
    } else {
        button.setBezelStyle(NSBezelStyle::Push);
        button.setTitle(&NSString::from_str("\u{203a}"));
    }
    button.setEnabled(row.props.enabled);
    button.setAccessibilityLabel(Some(&NSString::from_str(&row.props.label)));
    crate::forms::set_accessibility_help(&button, row.props.help.as_deref());
    target.wire(&button);
    (button, target)
}

impl FormNative {
    pub fn new(mtm: MainThreadMarker, wake: Wake) -> Self {
        let outer = NSView::new(mtm);
        let presses = Rc::new(Presses { rows: RefCell::default(), wake });
        let body = match swift() {
            Some(swift) => {
                // SAFETY: returns a +1 retained NSHostingView, created on the main thread.
                let raw = unsafe { (swift.create)() };
                let view = unsafe { Retained::from_raw(raw.cast::<NSView>()) }.expect("NDSwift returns a view");
                let context = Rc::as_ptr(&presses).cast_mut().cast();
                unsafe { (swift.on_press)(Retained::as_ptr(&view).cast_mut().cast(), context, Some(pressed)) };
                fill(&view, &outer);
                Body::Swift(view)
            }
            None => Body::Grid(None, Vec::new()),
        };
        Self { outer, body, presses, sections: Vec::new(), props: FormProps::default() }
    }

    /// Shows `sections` and their controls.
    pub fn apply(&mut self, mtm: MainThreadMarker, sections: &[SectionSpec]) {
        let mut rows = Vec::new();
        for section in sections {
            all_rows(&section.rows, &mut rows);
        }
        *self.presses.rows.borrow_mut() = rows
            .iter()
            .filter(|r| r.props.is_button())
            .map(|r| (r.node.0 as i64, (r.emit.clone(), r.props.clone())))
            .collect();
        match &mut self.body {
            Body::Swift(view) => {
                let swift = swift().expect("resolved at create");
                let raw: *mut c_void = Retained::as_ptr(view).cast_mut().cast();
                let text = CString::new(json(&self.props, sections)).expect("no NUL in JSON");
                unsafe { (swift.set)(raw, text.as_ptr()) };
                for slot in rows.iter().flat_map(|r| [&r.control, &r.leading, &r.accessory]).flatten() {
                    let child = Retained::as_ptr(&slot.view).cast_mut().cast();
                    unsafe { (swift.set_slot)(raw, slot.node.0 as i64, child, slot.size.0, slot.size.1) };
                }
            }
            Body::Grid(grid, targets) => {
                targets.clear();
                if let Some(old) = grid.take() {
                    old.removeFromSuperview();
                }
                let fresh = NSGridView::gridViewWithNumberOfColumns_rows(2, 0, mtm);
                fresh.columnAtIndex(0).setXPlacement(NSGridCellPlacement::Trailing);
                if let Some(title) = &self.props.title {
                    let label = NSTextField::labelWithString(&NSString::from_str(title), mtm);
                    label.setFont(Some(&NSFont::boldSystemFontOfSize(NSFont::systemFontSize() * 2.)));
                    let row = fresh.addRowWithViews(&NSArray::from_retained_slice(&[
                        Retained::into_super(Retained::into_super(label)),
                        NSView::new(mtm),
                    ]));
                    let index = fresh.indexOfRow(&row);
                    fresh
                        .mergeCellsInHorizontalRange_verticalRange(NSRange::new(0, 2), NSRange::new(index as usize, 1));
                }
                for section in sections {
                    if let Some(title) = &section.props.title {
                        let label = NSTextField::labelWithString(&NSString::from_str(title), mtm);
                        label.setFont(Some(&NSFont::boldSystemFontOfSize(NSFont::systemFontSize())));
                        let empty = NSView::new(mtm);
                        let row = fresh.addRowWithViews(&NSArray::from_retained_slice(&[
                            Retained::into_super(Retained::into_super(label)),
                            empty,
                        ]));
                        let index = fresh.indexOfRow(&row);
                        fresh.mergeCellsInHorizontalRange_verticalRange(
                            NSRange::new(0, 2),
                            NSRange::new(index as usize, 1),
                        );
                    }
                    let mut rows = Vec::new();
                    all_rows(&section.rows, &mut rows);
                    for row in rows {
                        let label = NSTextField::labelWithString(&NSString::from_str(&row.props.label), mtm);
                        label.setAlignment(NSTextAlignment::Right);
                        let label = Retained::into_super(Retained::into_super(label));
                        let views = [slot_view(&row.leading), Some(label)];
                        let label = line(mtm, views);
                        let value = row.props.value.as_ref().map(|value| {
                            let value = NSTextField::labelWithString(&NSString::from_str(value), mtm);
                            value.setTextColor(Some(&NSColor::secondaryLabelColor()));
                            Retained::into_super(Retained::into_super(value))
                        });
                        let press = row.props.is_button().then(|| {
                            let (button, target) = press_button(mtm, row, &self.presses);
                            targets.push(target);
                            Retained::into_super(Retained::into_super(button))
                        });
                        let parts = [slot_view(&row.accessory), value, slot_view(&row.control), press];
                        fresh.addRowWithViews(&NSArray::from_retained_slice(&[label, line(mtm, parts)]));
                    }
                }
                fill(&fresh, &self.outer);
                *grid = Some(fresh);
            }
        }
    }
}

impl Drop for FormNative {
    fn drop(&mut self) {
        if let (Body::Swift(view), Some(swift)) = (&self.body, swift()) {
            // SwiftUI can keep the view past this, and the presses go now.
            unsafe { (swift.on_press)(Retained::as_ptr(view).cast_mut().cast(), std::ptr::null_mut(), None) };
        }
    }
}
