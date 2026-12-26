//! `source_tree()` / `source_list()` as AppKit's source list: an `NSOutlineView` in
//! `NSTableViewStyle::SourceList` inside an `NSScrollView`, so selection, group rows, disclosure,
//! indentation, row height and the sidebar material are the system's.
//!
//! The outline tracks rows by object identity, so each node id keeps one `NSString` for the
//! widget's life: a nodes update reuses it, and the outline keeps open branches open and the
//! selection on its row. The data source answers from the props it was last given (3.13: no app
//! code in a data source). Programmatic selection, expansion and reloads never report back; a
//! user's selection, disclosure click, double click or action click is reported once.
//!
//! Rows drag in AppKit's own dragging session (the row's image follows the pointer across
//! windows), with the item on the pasteboard as [`DRAG_TYPE`]. The outline does not register as
//! a destination: the windows do, and nd hit-tests targets, so a row and an nd element drop on
//! the same targets. The slot line is a view in the outline placed by [`SourceTreeNative::drop_slot`].

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};

use nd_components::{
    ActionVisibility, ImageFit, SOURCE_ART, SOURCE_ART_RADIUS, SOURCE_DIMMED, SourceAction, SourceActionClicked,
    SourceActivated, SourceCollapsed, SourceExpanded, SourceIndex, SourceMenuRequested, SourceMiddleClicked,
    SourceNode, SourceSelected, SourceTreeProps,
};
use nd_ui::events::Emit;
use nd_ui::prelude::SharedString;
use nd_ui::{DragItem, DragPoint, DragSource, DropSlot, GesturePhase};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{AllocAnyThread, DefinedClass, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSAccessibility, NSAppearanceCustomization, NSBackgroundStyle, NSBezelStyle, NSButton, NSColor,
    NSControlTextEditingDelegate, NSDragOperation, NSDraggingSession, NSEvent, NSFont, NSFontWeightRegular,
    NSImageView, NSLayoutConstraint, NSLineBreakMode, NSMenu, NSOutlineView, NSOutlineViewDataSource,
    NSOutlineViewDelegate, NSPasteboardItem, NSPasteboardWriting, NSProgressIndicator, NSProgressIndicatorStyle,
    NSResponder, NSScrollView, NSTableCellView, NSTableColumn, NSTableRowView, NSTableViewAnimationOptions,
    NSTableViewDataSource, NSTableViewDelegate, NSTableViewRowSizeStyle, NSTableViewStyle, NSTextField, NSTrackingArea,
    NSTrackingAreaOptions, NSUserInterfaceItemIdentification, NSView,
};
use objc2_foundation::{
    MainThreadMarker, NSArray, NSIndexSet, NSInteger, NSNotification, NSObject, NSObjectProtocol, NSPoint, NSRect,
    NSRunLoop, NSRunLoopCommonModes, NSSize, NSString, NSTimer,
};

use crate::events::Wake;
use crate::media::image::{ImageSlot, Loaded};

/// What the data source answers from.
#[derive(Default)]
struct Data {
    nodes: Vec<SourceNode>,
    index: SourceIndex,
    /// One object per node id, kept while the id is listed.
    objects: HashMap<SharedString, Retained<NSString>>,
    actions: HashMap<SharedString, SourceAction>,
    visibility: ActionVisibility,
    drag_kind: Option<SharedString>,
    /// The row the app's editor stands in.
    editing: Option<SharedString>,
}

impl Data {
    fn node_index(&self, item: Option<&AnyObject>) -> Option<usize> {
        let key = item?.downcast_ref::<NSString>()?.to_string();
        self.index.by_id.get(key.as_str()).copied()
    }

    fn kids(&self, item: Option<&AnyObject>) -> &[usize] {
        match item {
            None => &self.index.roots,
            Some(_) => self.node_index(item).map_or(&[], |i| self.index.children[i].as_slice()),
        }
    }

    fn object(&self, i: usize) -> Retained<NSString> {
        self.objects[&self.nodes[i].id].clone()
    }

    fn set(&mut self, props: &SourceTreeProps) {
        self.nodes = props.nodes.clone();
        self.index = SourceIndex::new(&self.nodes);
        let mut objects = std::mem::take(&mut self.objects);
        self.objects = self
            .index
            .by_id
            .keys()
            .map(|id| (id.clone(), objects.remove(id).unwrap_or_else(|| NSString::from_str(id))))
            .collect();
        self.actions = props.actions.iter().map(|a| (a.id.clone(), a.clone())).collect();
        self.visibility = props.action_visibility;
        self.drag_kind = props.drag_kind.clone();
        self.editing = props.editing.clone();
    }

    /// The item row `i` drags as, if it drags.
    fn drag_item(&self, i: usize) -> Option<DragItem> {
        let node = &self.nodes[i];
        let kind = self.drag_kind.clone().filter(|_| !node.section && node.movable)?;
        Some(DragItem::new(kind, node.id.clone()))
    }
}

/// The pasteboard type an nd drag carries, with the dragged item's id as its string.
pub const DRAG_TYPE: &str = "dev.nativedesktop.drag";

/// AppKit's global coordinates (bottom-left origin) as nd's (top-left of the primary screen).
pub(crate) fn screen_point(mtm: MainThreadMarker, p: NSPoint) -> nd_core::Point {
    let primary = objc2_app_kit::NSScreen::screens(mtm).firstObject().map_or(0., |s| s.frame().size.height);
    nd_core::Point { x: p.x as f32, y: (primary - p.y) as f32 }
}

pub(crate) struct Shared {
    data: RefCell<Data>,
    emit: Emit,
    wake: Wake,
    /// Set while nd changes the outline (reload, expansion replay, selection), so the delegate
    /// does not report it back.
    programmatic: Cell<bool>,
    /// A right click on a row asks for its menu (`SourceTreeProps::row_menus`).
    row_menus: Cell<bool>,
    /// The app's editor (`SourceTree::editor`), laid over the editing row's title.
    editor: RefCell<Option<Retained<NSView>>>,
    /// AppKit's dragging session from this outline runs.
    dragging: Cell<bool>,
}

impl Shared {
    fn report<E: 'static>(&self, event: E) {
        if !self.programmatic.get() {
            self.emit.emit(event);
            self.wake.wake();
        }
    }

    fn key_of(&self, item: Option<&AnyObject>) -> Option<SharedString> {
        let data = self.data.borrow();
        data.node_index(item).map(|i| data.nodes[i].id.clone())
    }
}

pub struct SourceIvars {
    shared: Rc<Shared>,
}

define_class!(
    // SAFETY: NSOutlineView has no subclassing requirements beyond calling super in the
    // override below, and this type does not implement Drop.
    #[unsafe(super(NSOutlineView, objc2_app_kit::NSTableView, objc2_app_kit::NSControl, NSView, NSResponder))]
    #[thread_kind = MainThreadOnly]
    #[ivars = SourceIvars]
    struct NdOutlineView;

    impl NdOutlineView {
        // AppKit asks on a right click and on a control-click. The app builds the menu on its
        // next frame and nd shows it then, so none is shown now, and the selection stays as it
        // is: on macOS a row's menu acts on the clicked row, which Finder and Mail leave
        // unselected.
        #[unsafe(method_id(menuForEvent:))]
        fn menu_for_event(&self, event: &NSEvent) -> Option<Retained<NSMenu>> {
            if self.request_menu(event) { None } else { unsafe { msg_send![super(self), menuForEvent: event] } }
        }

        // NSView passes a right click on to the next responder when menuForEvent: gives no menu,
        // which would open the menu of whatever GPUI draws behind the list as well.
        #[unsafe(method(rightMouseDown:))]
        fn right_mouse_down(&self, event: &NSEvent) {
            if !self.request_menu(event) {
                unsafe { msg_send![super(self), rightMouseDown: event] }
            }
        }

        #[unsafe(method(otherMouseDown:))]
        fn other_mouse_down(&self, event: &NSEvent) {
            let row = (event.buttonNumber() == 2).then(|| self.row_id(event)).flatten();
            match row {
                Some(id) => self.ivars().shared.report(SourceMiddleClicked { id }),
                None => unsafe { msg_send![super(self), otherMouseDown: event] },
            }
        }
    }
);

impl NdOutlineView {
    fn new(mtm: MainThreadMarker, shared: Rc<Shared>) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(SourceIvars { shared });
        unsafe { msg_send![super(this), initWithFrame: NSRect::ZERO] }
    }

    /// The id of the row under `event`; `None` over a section header or no row.
    fn row_id(&self, event: &NSEvent) -> Option<SharedString> {
        let row = self.rowAtPoint(self.convertPoint_fromView(event.locationInWindow(), None));
        let item = (row >= 0).then(|| self.itemAtRow(row)).flatten()?;
        let data = self.ivars().shared.data.borrow();
        data.node_index(Some(&item)).filter(|&i| !data.nodes[i].section).map(|i| data.nodes[i].id.clone())
    }

    /// Reports a menu request for the row under `event`, in the coordinates of the tree's
    /// view (its scroll view). False when the tree has no row menus or no row is there.
    fn request_menu(&self, event: &NSEvent) -> bool {
        let shared = &self.ivars().shared;
        if !shared.row_menus.get() {
            return false;
        }
        let (Some(id), Some(scroll)) = (self.row_id(event), self.enclosingScrollView()) else { return false };
        let at = scroll.convertPoint_fromView(event.locationInWindow(), None);
        let node = shared.emit.node();
        shared.emit.emit(SourceMenuRequested { node, id, x: at.x as f32, y: at.y as f32 });
        shared.wake.wake();
        true
    }
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements and this type does not implement Drop.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = SourceIvars]
    struct NdSourceTree;

    unsafe impl NSObjectProtocol for NdSourceTree {}
    unsafe impl NSTableViewDataSource for NdSourceTree {}
    unsafe impl NSControlTextEditingDelegate for NdSourceTree {}
    unsafe impl NSTableViewDelegate for NdSourceTree {}

    unsafe impl NSOutlineViewDataSource for NdSourceTree {
        #[unsafe(method(outlineView:numberOfChildrenOfItem:))]
        fn number_of_children(&self, _outline: &NSOutlineView, item: Option<&AnyObject>) -> NSInteger {
            self.ivars().shared.data.borrow().kids(item).len() as NSInteger
        }

        #[unsafe(method_id(outlineView:child:ofItem:))]
        fn child(&self, _outline: &NSOutlineView, index: NSInteger, item: Option<&AnyObject>) -> Retained<AnyObject> {
            let data = self.ivars().shared.data.borrow();
            let i = data.kids(item)[index as usize];
            Retained::into_super(Retained::into_super(data.object(i)))
        }

        #[unsafe(method_id(outlineView:pasteboardWriterForItem:))]
        fn pasteboard_writer(
            &self,
            _outline: &NSOutlineView,
            item: &AnyObject,
        ) -> Option<Retained<ProtocolObject<dyn NSPasteboardWriting>>> {
            let data = self.ivars().shared.data.borrow();
            data.node_index(Some(item)).and_then(|i| data.drag_item(i)).map(|dragged| {
                let writer = NSPasteboardItem::new();
                writer.setString_forType(&NSString::from_str(&dragged.id), &NSString::from_str(DRAG_TYPE));
                ProtocolObject::from_retained(writer)
            })
        }

        #[unsafe(method(outlineView:draggingSession:willBeginAtPoint:forItems:))]
        fn drag_began(&self, outline: &NSOutlineView, session: &NSDraggingSession, point: NSPoint, items: &NSArray) {
            // A drop nowhere is the app's to place (a tab torn out to a new window), not a
            // failure to animate back from.
            session.setAnimatesToStartingPositionsOnCancelOrFail(false);
            let shared = &self.ivars().shared;
            shared.dragging.set(true);
            let item = {
                let data = shared.data.borrow();
                items.firstObject().and_then(|o| data.node_index(Some(&o))).and_then(|i| data.drag_item(i))
            };
            if let Some(item) = item {
                let at = DragPoint::Screen(screen_point(MainThreadMarker::from(outline), point));
                shared.report(DragSource { item, phase: GesturePhase::Began, at, native: true, modifiers: Default::default() });
            }
        }

        #[unsafe(method(outlineView:draggingSession:endedAtPoint:operation:))]
        fn drag_ended(&self, outline: &NSOutlineView, _session: &NSDraggingSession, point: NSPoint, _op: NSDragOperation) {
            let shared = &self.ivars().shared;
            shared.dragging.set(false);
            crate::events::drag_over();
            let item = DragItem::new(shared.data.borrow().drag_kind.clone().unwrap_or_default(), "");
            let at = DragPoint::Screen(screen_point(MainThreadMarker::from(outline), point));
            shared.report(DragSource { item, phase: GesturePhase::Ended, at, native: true, modifiers: Default::default() });
        }

        // A section is expandable too, or the outline would never show its rows; it just
        // draws no disclosure.
        #[unsafe(method(outlineView:isItemExpandable:))]
        fn expandable(&self, _outline: &NSOutlineView, item: &AnyObject) -> bool {
            let data = self.ivars().shared.data.borrow();
            data.node_index(Some(item)).is_some_and(|i| data.nodes[i].has_children || !data.index.children[i].is_empty())
        }
    }

    unsafe impl NSOutlineViewDelegate for NdSourceTree {
        #[unsafe(method(outlineView:isGroupItem:))]
        fn is_group(&self, _outline: &NSOutlineView, item: &AnyObject) -> bool {
            let data = self.ivars().shared.data.borrow();
            data.node_index(Some(item)).is_some_and(|i| data.nodes[i].section)
        }

        // Sections open and close from app state only: the source list's group look.
        #[unsafe(method(outlineView:shouldShowOutlineCellForItem:))]
        fn shows_disclosure(&self, _outline: &NSOutlineView, item: &AnyObject) -> bool {
            let data = self.ivars().shared.data.borrow();
            data.node_index(Some(item)).is_some_and(|i| !data.nodes[i].section)
        }

        #[unsafe(method(outlineView:shouldSelectItem:))]
        fn should_select(&self, _outline: &NSOutlineView, item: &AnyObject) -> bool {
            let data = self.ivars().shared.data.borrow();
            data.node_index(Some(item)).is_some_and(|i| data.nodes[i].selectable && !data.nodes[i].section)
        }

        #[unsafe(method(outlineView:heightOfRowByItem:))]
        fn height(&self, outline: &NSOutlineView, item: &AnyObject) -> f64 {
            let data = self.ivars().shared.data.borrow();
            if data.node_index(Some(item)).is_some_and(|i| data.nodes[i].section) {
                return GROUP_ROW;
            }
            if data.node_index(Some(item)).is_some_and(|i| data.nodes[i].separator) {
                return SEPARATOR_ROW;
            }
            let node = data.node_index(Some(item)).map(|i| &data.nodes[i]);
            let (caption, meter) = node.map_or((false, false), |n| (n.caption.is_some(), n.meter.is_some()));
            if !caption && !meter {
                return outline.rowHeight();
            }
            // The title, a caption in the small system font under it and a meter under that,
            // between the padding the cell pins them with.
            let mtm = MainThreadMarker::from(outline);
            let caption = if caption { text_line(mtm, NSFont::smallSystemFontSize()) } else { 0. };
            let meter = if meter { METER_GAP + METER_HEIGHT } else { 0. };
            (text_line(mtm, NSFont::systemFontSize()) + caption + meter + 2. * STACK_PAD).max(outline.rowHeight())
        }

        #[unsafe(method_id(outlineView:rowViewForItem:))]
        fn row_view(&self, outline: &NSOutlineView, _item: &AnyObject) -> Option<Retained<NSTableRowView>> {
            let mtm = MainThreadMarker::from(outline);
            let row = NdSourceRowView::alloc(mtm).set_ivars(RowIvars { visibility: Cell::new(self.ivars().shared.data.borrow().visibility), inside: Cell::new(false) });
            let row: Retained<NdSourceRowView> = unsafe { msg_send![super(row), init] };
            Some(Retained::into_super(row))
        }

        #[unsafe(method_id(outlineView:viewForTableColumn:item:))]
        fn view_for(
            &self,
            outline: &NSOutlineView,
            _column: Option<&NSTableColumn>,
            item: &AnyObject,
        ) -> Option<Retained<NSView>> {
            self.cell_for(outline, item)
        }

        #[unsafe(method(outlineViewSelectionDidChange:))]
        fn selection_changed(&self, notification: &NSNotification) {
            let Some(outline) = notification.object().and_then(|o| o.downcast::<NSOutlineView>().ok()) else { return };
            let shared = &self.ivars().shared;
            if let Some(id) = shared.key_of(outline.itemAtRow(outline.selectedRow()).as_deref()) {
                shared.report(SourceSelected { id });
            }
        }

        #[unsafe(method(outlineViewItemDidExpand:))]
        fn did_expand(&self, notification: &NSNotification) {
            let shared = &self.ivars().shared;
            if let Some(id) = shared.key_of(changed_item(notification).as_deref()) {
                shared.report(SourceExpanded { id });
            }
        }

        #[unsafe(method(outlineViewItemDidCollapse:))]
        fn did_collapse(&self, notification: &NSNotification) {
            let shared = &self.ivars().shared;
            if let Some(id) = shared.key_of(changed_item(notification).as_deref()) {
                shared.report(SourceCollapsed { id });
            }
        }
    }

    impl NdSourceTree {
        #[unsafe(method(rowDoubleClicked:))]
        fn row_double_clicked(&self, outline: &NSOutlineView) {
            let shared = &self.ivars().shared;
            if outline.clickedRow() >= 0
                && let Some(id) = shared.key_of(outline.itemAtRow(outline.clickedRow()).as_deref())
            {
                shared.report(SourceActivated { id });
            }
        }
    }
);

impl NdSourceTree {
    fn cell_for(&self, outline: &NSOutlineView, item: &AnyObject) -> Option<Retained<NSView>> {
        let shared = &self.ivars().shared;
        let data = shared.data.borrow();
        let i = data.node_index(Some(item))?;
        let node = &data.nodes[i];
        let id = NSString::from_str(if node.section { SECTION_CELL } else { ROW_CELL });
        let reused = unsafe { outline.makeViewWithIdentifier_owner(&id, Some(self)) }
            .and_then(|v| v.downcast::<NdSourceCell>().ok());
        let cell = reused.unwrap_or_else(|| {
            let cell = NdSourceCell::new(MainThreadMarker::from(outline), Rc::downgrade(shared));
            cell.setIdentifier(Some(&id));
            cell
        });
        let actions: Vec<SourceAction> = node.actions.iter().filter_map(|a| data.actions.get(a).cloned()).collect();
        cell.configure(node, &actions, data.visibility == ActionVisibility::Always);
        let editor = shared.editor.borrow();
        cell.set_editor(editor.as_deref().filter(|_| data.editing.as_ref() == Some(&node.id)));
        Some(Retained::into_super(Retained::into_super(cell)))
    }
}

/// The item an expand or collapse notification names (`userInfo["NSObject"]`).
fn changed_item(notification: &NSNotification) -> Option<Retained<AnyObject>> {
    let info = notification.userInfo()?;
    info.objectForKey(&NSString::from_str("NSObject"))
}

fn text_line(mtm: MainThreadMarker, size: f64) -> f64 {
    let probe = NSTextField::labelWithString(&NSString::from_str("Ag"), mtm);
    probe.setFont(Some(&NSFont::systemFontOfSize(size)));
    probe.intrinsicContentSize().height.ceil()
}

/// The height AppKit gives a source list's group row when no delegate sizes it, at every sidebar
/// size (measured on macOS 27; AppKit has no API for it). The outline adds the space above
/// a section itself, so a header sits as Finder's do.
/// A separator row: as tall as its name in the small font with air around it.
const SEPARATOR_ROW: f64 = 24.; // nd-lint: allow, the separator's own size
const GROUP_ROW: f64 = 19.; // nd-lint: allow, AppKit's own group row height, which it does not expose

/// The box every row's icon is centred in, so titles start at one x whatever each symbol's own
/// width, and the space between it and the title: Finder's sidebar at the medium size.
const ICON_BOX: f64 = 23.; // nd-lint: allow, measured from Finder's sidebar, which AppKit does not expose
const ICON_GAP: f64 = 6.; // nd-lint: allow, as above
/// A row's capacity meter: a hairline bar, as the storage bars in System Settings.
const METER_HEIGHT: f64 = 3.; // nd-lint: allow, the meter's own size
const METER_GAP: f64 = 3.; // nd-lint: allow, the meter's own size
/// Above and below a row that stacks a caption or a meter under its title.
const STACK_PAD: f64 = 5.; // nd-lint: allow, half of what a one line row leaves around its title

const ROW_CELL: &str = "nd.source.row";
/// How close to the visible rows' edge a drag scrolls the list, and how far a call scrolls it
/// at the very edge.
const AUTOSCROLL_EDGE: f64 = 24.;
const AUTOSCROLL_STEP: f64 = 12.;
const AUTOSCROLL_TICK: f64 = 1. / 60.;
const SECTION_CELL: &str = "nd.source.section";

pub struct RowIvars {
    visibility: Cell<ActionVisibility>,
    /// The pointer is over the row.
    inside: Cell<bool>,
}

define_class!(
    /// Shows a row's trailing actions while the pointer is over it, when they show on hover.
    // SAFETY: NSTableRowView has no subclassing requirements beyond calling super; no Drop.
    #[unsafe(super(NSTableRowView, NSView, NSResponder))]
    #[thread_kind = MainThreadOnly]
    #[ivars = RowIvars]
    struct NdSourceRowView;

    impl NdSourceRowView {
        #[unsafe(method(updateTrackingAreas))]
        fn update_tracking_areas(&self) {
            let _: () = unsafe { msg_send![super(self), updateTrackingAreas] };
            for area in self.trackingAreas().iter() {
                if area.owner().is_some_and(|o| std::ptr::eq(&*o, (self as *const Self).cast())) {
                    self.removeTrackingArea(&area);
                }
            }
            if self.ivars().visibility.get() == ActionVisibility::Always {
                return;
            }
            let options = NSTrackingAreaOptions::MouseEnteredAndExited | NSTrackingAreaOptions::ActiveInKeyWindow;
            let area = unsafe {
                NSTrackingArea::initWithRect_options_owner_userInfo(
                    NSTrackingArea::alloc(),
                    self.bounds(),
                    options,
                    Some(self),
                    None,
                )
            };
            self.addTrackingArea(&area);
        }

        // An unemphasized selection leaves the cells' background style at Normal, so they hear
        // about it here.
        #[unsafe(method(setSelected:))]
        fn set_selected(&self, selected: bool) {
            let _: () = unsafe { msg_send![super(self), setSelected: selected] };
            for sub in self.subviews().iter() {
                if let Some(cell) = sub.downcast_ref::<NdSourceCell>() {
                    cell.recolour(cell.backgroundStyle());
                }
            }
            self.refresh_actions();
        }

        // A reused cell comes in with its actions as its last row left them.
        #[unsafe(method(didAddSubview:))]
        fn did_add_subview(&self, sub: &NSView) {
            let _: () = unsafe { msg_send![super(self), didAddSubview: sub] };
            self.refresh_actions();
        }

        #[unsafe(method(mouseEntered:))]
        fn mouse_entered(&self, _event: &NSEvent) {
            self.show_actions(true);
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _event: &NSEvent) {
            self.show_actions(false);
        }
    }
);

impl NdSourceRowView {
    fn show_actions(&self, inside: bool) {
        self.ivars().inside.set(inside);
        self.refresh_actions();
    }

    fn refresh_actions(&self) {
        let visible = self.ivars().visibility.get().shows(self.ivars().inside.get(), self.isSelected());
        for sub in self.subviews().iter() {
            if let Some(cell) = sub.downcast_ref::<NdSourceCell>() {
                cell.set_actions_visible(visible);
            }
        }
    }
}

pub struct CellIvars {
    tree: Weak<Shared>,
    icon: Retained<NSImageView>,
    /// The row's artwork, in the icon's place; the icon shows over it until a picture lands.
    art: Retained<NSView>,
    slot: ImageSlot,
    caption: Retained<NSTextField>,
    /// The capacity meter: a track with its filled part inside, both layers.
    meter: Retained<NSView>,
    meter_fill: Retained<NSView>,
    meter_width: RefCell<Option<Retained<NSLayoutConstraint>>>,
    badge: Retained<NSTextField>,
    actions: Retained<NSView>,
    /// A busy row's spinner, at the trailing edge while its actions are hidden.
    spinner: Retained<NSProgressIndicator>,
    busy: Cell<bool>,
    /// A separator row's rule, after its name.
    rule: Retained<objc2_app_kit::NSBox>,
    separator: Cell<bool>,
    /// The app's editor while this cell's row is being edited, and what places it.
    editor: RefCell<Option<Retained<NSView>>>,
    editor_constraints: RefCell<Vec<Retained<NSLayoutConstraint>>>,
    /// The node the cell shows now, and the action ids of its buttons in order.
    node: RefCell<SharedString>,
    buttons: RefCell<Vec<(Retained<NSButton>, SharedString)>>,
    constraints: RefCell<Vec<Retained<NSLayoutConstraint>>>,
}

define_class!(
    /// A source list row: the system's image view and text field in an `NSTableCellView`, an
    /// optional caption line under the title, the badge and trailing actions at the end.
    /// Spacing is AppKit's system spacing and sizes are the controls' own, so the row matches
    /// Finder's and Mail's.
    // SAFETY: as above.
    #[unsafe(super(NSTableCellView, NSView, NSResponder))]
    #[thread_kind = MainThreadOnly]
    #[ivars = CellIvars]
    struct NdSourceCell;

    impl NdSourceCell {
        #[unsafe(method(setBackgroundStyle:))]
        fn set_background_style(&self, style: NSBackgroundStyle) {
            let _: () = unsafe { msg_send![super(self), setBackgroundStyle: style] };
            self.recolour(style);
        }

        #[unsafe(method(viewDidChangeEffectiveAppearance))]
        fn appearance_changed(&self) {
            let _: () = unsafe { msg_send![super(self), viewDidChangeEffectiveAppearance] };
            self.recolour(self.backgroundStyle());
        }

        #[unsafe(method(actionClicked:))]
        fn action_clicked(&self, sender: &NSButton) {
            self.fire(sender);
        }
    }
);

impl NdSourceCell {
    fn fire(&self, sender: &NSButton) {
        let Some(tree) = self.ivars().tree.upgrade() else { return };
        let action = {
            let buttons = self.ivars().buttons.borrow();
            buttons.iter().find(|(b, _)| std::ptr::eq::<NSButton>(&**b, sender)).map(|(_, a)| a.clone())
        };
        let Some(action) = action else { return };
        let id = self.ivars().node.borrow().clone();
        tree.report(SourceActionClicked { id, action });
    }

    fn new(mtm: MainThreadMarker, tree: Weak<Shared>) -> Retained<Self> {
        let label = || {
            let f = NSTextField::labelWithString(&NSString::new(), mtm);
            f.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
            f.setTranslatesAutoresizingMaskIntoConstraints(false);
            f
        };
        let ivars = CellIvars {
            tree,
            icon: NSImageView::new(mtm),
            art: NSView::new(mtm),
            slot: ImageSlot::new(),
            caption: label(),
            meter: NSView::new(mtm),
            meter_fill: NSView::new(mtm),
            meter_width: RefCell::default(),
            badge: label(),
            actions: NSView::new(mtm),
            spinner: NSProgressIndicator::new(mtm),
            busy: Cell::new(false),
            rule: crate::controls::separator(mtm),
            separator: Cell::new(false),
            editor: RefCell::default(),
            editor_constraints: RefCell::default(),
            node: RefCell::default(),
            buttons: RefCell::default(),
            constraints: RefCell::default(),
        };
        let this = Self::alloc(mtm).set_ivars(ivars);
        let this: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: NSRect::ZERO] };
        let title = label();
        this.addSubview(&title);
        unsafe { this.setTextField(Some(&title)) };
        let iv = this.ivars();
        iv.icon.setTranslatesAutoresizingMaskIntoConstraints(false);
        iv.art.setTranslatesAutoresizingMaskIntoConstraints(false);
        iv.art.setWantsLayer(true);
        if let Some(layer) = iv.art.layer() {
            layer.addSublayer(&iv.slot.0.layer);
        }
        iv.slot.0.layer.setCornerRadius(f64::from(SOURCE_ART_RADIUS));
        let icon = iv.icon.clone();
        iv.slot.on_load(move |loaded| {
            if matches!(loaded, Loaded::Ready(_)) {
                icon.setHidden(true);
            }
        });
        iv.caption.setFont(Some(&NSFont::systemFontOfSize(NSFont::smallSystemFontSize())));
        iv.badge
            .setFont(Some(&NSFont::monospacedDigitSystemFontOfSize_weight(NSFont::smallSystemFontSize(), unsafe {
                NSFontWeightRegular
            })));
        iv.actions.setTranslatesAutoresizingMaskIntoConstraints(false);
        for v in [&*iv.meter, &*iv.meter_fill] {
            v.setTranslatesAutoresizingMaskIntoConstraints(false);
            v.setWantsLayer(true);
            if let Some(layer) = v.layer() {
                layer.setCornerRadius(METER_HEIGHT / 2.);
            }
        }
        iv.meter.addSubview(&iv.meter_fill);
        iv.spinner.setStyle(NSProgressIndicatorStyle::Spinning);
        iv.spinner.setControlSize(objc2_app_kit::NSControlSize::Small);
        iv.spinner.setIndeterminate(true);
        iv.spinner.setDisplayedWhenStopped(false);
        iv.spinner.setTranslatesAutoresizingMaskIntoConstraints(false);
        this.addSubview(&iv.spinner);
        iv.rule.setTranslatesAutoresizingMaskIntoConstraints(false);
        this.addSubview(&iv.rule);
        for v in [&*iv.art as &NSView, &iv.icon, &iv.caption, &iv.meter, &iv.badge, &iv.actions] {
            this.addSubview(v);
        }
        NSLayoutConstraint::activateConstraints(&NSArray::from_retained_slice(&[
            iv.spinner.trailingAnchor().constraintEqualToAnchor(&iv.actions.trailingAnchor()),
            iv.spinner.centerYAnchor().constraintEqualToAnchor(&this.centerYAnchor()),
            iv.meter.heightAnchor().constraintEqualToConstant(METER_HEIGHT),
            iv.meter_fill.leadingAnchor().constraintEqualToAnchor(&iv.meter.leadingAnchor()),
            iv.meter_fill.topAnchor().constraintEqualToAnchor(&iv.meter.topAnchor()),
            iv.meter_fill.bottomAnchor().constraintEqualToAnchor(&iv.meter.bottomAnchor()),
        ]));
        unsafe { this.setImageView(Some(&iv.icon)) };
        this
    }

    fn title(&self) -> Retained<NSTextField> {
        unsafe { self.textField() }.expect("title field")
    }

    fn configure(&self, node: &SourceNode, actions: &[SourceAction], always: bool) {
        let mtm = MainThreadMarker::from(self);
        let iv = self.ivars();
        *iv.node.borrow_mut() = node.id.clone();
        let title = self.title();
        title.setStringValue(&NSString::from_str(&node.title));
        let image = node.icon.filter(|_| !node.section).and_then(|i| crate::icons::symbol(i.lucide()));
        iv.icon.setImage(image.as_deref());
        let artwork = node.artwork.clone().filter(|_| !node.section);
        iv.art.setHidden(artwork.is_none());
        iv.slot.set_source(artwork, ImageFit::Cover, false);
        iv.icon.setHidden(image.is_none() || (!iv.art.isHidden() && iv.slot.is_showing()));
        let caption = node.caption.as_deref().filter(|_| !node.section);
        iv.caption.setStringValue(&NSString::from_str(caption.unwrap_or("")));
        iv.caption.setHidden(caption.is_none());
        let meter = node.meter.filter(|_| !node.section);
        iv.meter.setHidden(meter.is_none());
        if let Some(old) = iv.meter_width.borrow_mut().take() {
            old.setActive(false);
        }
        if let Some(fraction) = meter {
            let width = iv
                .meter_fill
                .widthAnchor()
                .constraintEqualToAnchor_multiplier(&iv.meter.widthAnchor(), f64::from(fraction.clamp(0., 1.)));
            width.setActive(true);
            *iv.meter_width.borrow_mut() = Some(width);
            iv.meter.setAccessibilityLabel(Some(&NSString::from_str(&format!("{:.0}% used", fraction * 100.))));
        }
        let badge = node.badge.as_deref().filter(|_| !node.section);
        iv.badge.setStringValue(&NSString::from_str(badge.unwrap_or("")));
        iv.badge.setHidden(badge.is_none());

        for (b, _) in iv.buttons.borrow_mut().drain(..) {
            b.removeFromSuperview();
        }
        let mut buttons = Vec::new();
        for action in actions.iter().filter(|_| !node.section) {
            let target: &AnyObject = self;
            let button = match &action.label {
                Some(label) => {
                    let b = unsafe {
                        NSButton::buttonWithTitle_target_action(
                            &NSString::from_str(label),
                            Some(target),
                            Some(sel!(actionClicked:)),
                            mtm,
                        )
                    };
                    b.setBezelStyle(NSBezelStyle::Push);
                    b.setControlSize(objc2_app_kit::NSControlSize::Small);
                    b
                }
                None => {
                    let image = crate::icons::symbol(action.icon.lucide());
                    let b = unsafe {
                        match image {
                            Some(image) => NSButton::buttonWithImage_target_action(
                                &image,
                                Some(target),
                                Some(sel!(actionClicked:)),
                                mtm,
                            ),
                            None => NSButton::buttonWithTitle_target_action(
                                &NSString::from_str(action.icon.lucide()),
                                Some(target),
                                Some(sel!(actionClicked:)),
                                mtm,
                            ),
                        }
                    };
                    b.setBordered(false);
                    b
                }
            };
            if action.destructive {
                button.setContentTintColor(Some(&NSColor::systemRedColor()));
            }
            if let Some(tip) = &action.tooltip {
                button.setToolTip(Some(&NSString::from_str(tip)));
            }
            button.setAccessibilityLabel(Some(&NSString::from_str(&action.accessible_label())));
            button.setTranslatesAutoresizingMaskIntoConstraints(false);
            iv.actions.addSubview(&button);
            buttons.push((button, action.id.clone()));
        }
        *iv.buttons.borrow_mut() = buttons;
        // A separator: its name in the small font at secondary ink, then the rule.
        let separator = node.separator && !node.section;
        iv.separator.set(separator);
        iv.rule.setHidden(!separator);
        if separator {
            iv.icon.setHidden(true);
            iv.art.setHidden(true);
        }
        title.setHidden(separator && node.title.is_empty());
        let size = if separator { NSFont::smallSystemFontSize() } else { NSFont::systemFontSize() };
        title.setFont(Some(&NSFont::systemFontOfSize(size)));
        let ink = if separator { NSColor::secondaryLabelColor() } else { NSColor::labelColor() };
        title.setTextColor(Some(&ink));
        self.constrain(node.section);
        if !iv.art.isHidden() {
            let side = f64::from(SOURCE_ART);
            iv.slot.place(NSRect::new(NSPoint::ZERO, NSSize::new(side, side)), crate::media::scale_of(self));
        }
        let dim = if node.dims() { f64::from(SOURCE_DIMMED) } else { 1. };
        for v in [&*title as &NSView, &iv.icon, &iv.art, &iv.caption] {
            v.setAlphaValue(dim);
        }
        iv.busy.set(node.busy && !node.section);
        self.recolour(self.backgroundStyle());
        // Alpha, never hidden: a hidden button would hand its width to the title and the row
        // would shift under the pointer.
        self.set_actions_visible(always);
    }

    pub(crate) fn set_actions_visible(&self, visible: bool) {
        let iv = self.ivars();
        for (b, _) in iv.buttons.borrow().iter() {
            b.setAlphaValue(if visible { 1. } else { 0. });
            b.setEnabled(visible);
        }
        // The spinner gives way to the actions under the pointer.
        if iv.busy.get() && !visible {
            unsafe { iv.spinner.startAnimation(None) };
        } else {
            unsafe { iv.spinner.stopAnimation(None) };
        }
    }

    /// Lays `editor` over the title, or gives the title back. Moving the editor between cells
    /// re-parents it in place, so a field keeps its focus and text.
    pub(crate) fn set_editor(&self, editor: Option<&NSView>) {
        let iv = self.ivars();
        let held = iv.editor.borrow().clone();
        if held.as_deref().map(|v| v as *const NSView) == editor.map(|v| v as *const NSView) {
            // A reconfigured cell shows its title again; the editor still covers it.
            if editor.is_some() {
                self.title().setHidden(true);
            }
            return;
        }
        NSLayoutConstraint::deactivateConstraints(&NSArray::from_retained_slice(&iv.editor_constraints.take()));
        if let Some(old) = held
            && unsafe { old.superview() }.is_some_and(|s| std::ptr::eq(&*s, (self as *const Self).cast()))
        {
            old.removeFromSuperview();
        }
        let title = self.title();
        let Some(editor) = editor else {
            *iv.editor.borrow_mut() = None;
            title.setHidden(iv.separator.get() && title.stringValue().length() == 0);
            return;
        };
        editor.setTranslatesAutoresizingMaskIntoConstraints(false);
        self.addSubview(editor);
        let c = vec![
            editor.leadingAnchor().constraintEqualToAnchor(&title.leadingAnchor()),
            editor.trailingAnchor().constraintEqualToAnchor_constant(&iv.actions.leadingAnchor(), -4.),
            editor.centerYAnchor().constraintEqualToAnchor(&self.centerYAnchor()),
        ];
        NSLayoutConstraint::activateConstraints(&NSArray::from_retained_slice(&c));
        *iv.editor_constraints.borrow_mut() = c;
        *iv.editor.borrow_mut() = Some(objc2::Message::retain(editor));
        title.setHidden(true);
    }

    /// Whether the cell shows its spinner now.
    pub(crate) fn spinning(&self) -> bool {
        self.ivars().busy.get() && self.ivars().buttons.borrow().iter().all(|(b, _)| b.alphaValue() == 0.)
    }

    fn recolour(&self, style: NSBackgroundStyle) {
        let iv = self.ivars();
        let secondary = if style == NSBackgroundStyle::Emphasized {
            NSColor::alternateSelectedControlTextColor()
        } else {
            NSColor::secondaryLabelColor()
        };
        iv.caption.setTextColor(Some(&secondary));
        // Layer colours do not follow the appearance on their own.
        self.effectiveAppearance().performAsCurrentDrawingAppearance(&block2::RcBlock::new(|| {
            let (track, fill) = if style == NSBackgroundStyle::Emphasized {
                (
                    NSColor::alternateSelectedControlTextColor().colorWithAlphaComponent(0.3),
                    NSColor::alternateSelectedControlTextColor(),
                )
            } else {
                (NSColor::quaternaryLabelColor(), NSColor::secondaryLabelColor())
            };
            if let Some(layer) = iv.meter.layer() {
                layer.setBackgroundColor(Some(&track.CGColor()));
            }
            if let Some(layer) = iv.meter_fill.layer() {
                layer.setBackgroundColor(Some(&fill.CGColor()));
            }
        }));
        // Counts recede behind the title, as in Notes' and Mail's sidebars, at the secondary text
        // token. On the unemphasized selection grey that token is under 4.5:1, so a selected
        // row's count takes the title's colour.
        let selected = unsafe { self.superview() }
            .and_then(|v| v.downcast::<NSTableRowView>().ok())
            .is_some_and(|r| r.isSelected());
        let badge = match style {
            NSBackgroundStyle::Emphasized => secondary,
            _ if selected => NSColor::labelColor(),
            _ => crate::look::Color::Legible(crate::look::SystemText::Secondary).ns_color(),
        };
        iv.badge.setTextColor(Some(&badge));
    }

    /// The row's constraints for what it shows now. Hidden views still constrain, so every
    /// absent element's slot goes with it.
    fn constrain(&self, section: bool) {
        let iv = self.ivars();
        let title = self.title();
        NSLayoutConstraint::deactivateConstraints(&NSArray::from_retained_slice(&iv.constraints.borrow()));
        let mut c: Vec<Retained<NSLayoutConstraint>> = Vec::new();
        let has_art = !iv.art.isHidden();
        let has_icon = !iv.icon.isHidden();
        let has_caption = !iv.caption.isHidden();
        if has_art {
            let side = f64::from(SOURCE_ART);
            c.push(iv.art.leadingAnchor().constraintEqualToAnchor(&self.leadingAnchor()));
            c.push(iv.art.centerYAnchor().constraintEqualToAnchor(&self.centerYAnchor()));
            c.push(iv.art.widthAnchor().constraintEqualToConstant(side));
            c.push(iv.art.heightAnchor().constraintEqualToConstant(side));
            c.push(iv.icon.centerXAnchor().constraintEqualToAnchor(&iv.art.centerXAnchor()));
            c.push(iv.icon.centerYAnchor().constraintEqualToAnchor(&iv.art.centerYAnchor()));
            c.push(
                title
                    .leadingAnchor()
                    .constraintEqualToSystemSpacingAfterAnchor_multiplier(&iv.art.trailingAnchor(), 1.),
            );
        } else if has_icon {
            c.push(iv.icon.centerXAnchor().constraintEqualToAnchor_constant(&self.leadingAnchor(), ICON_BOX / 2.));
            c.push(iv.icon.centerYAnchor().constraintEqualToAnchor(&self.centerYAnchor()));
            c.push(title.leadingAnchor().constraintEqualToAnchor_constant(&self.leadingAnchor(), ICON_BOX + ICON_GAP));
        } else {
            c.push(title.leadingAnchor().constraintEqualToAnchor(&self.leadingAnchor()));
        }
        if has_caption {
            c.push(title.topAnchor().constraintEqualToAnchor_constant(&self.topAnchor(), STACK_PAD));
            c.push(iv.caption.topAnchor().constraintEqualToAnchor(&title.bottomAnchor()));
            c.push(iv.caption.leadingAnchor().constraintEqualToAnchor(&title.leadingAnchor()));
            c.push(iv.caption.trailingAnchor().constraintLessThanOrEqualToAnchor(&iv.actions.leadingAnchor()));
        } else if !iv.meter.isHidden() {
            c.push(title.topAnchor().constraintEqualToAnchor_constant(&self.topAnchor(), STACK_PAD));
        } else {
            c.push(title.centerYAnchor().constraintEqualToAnchor(&self.centerYAnchor()));
        }
        if !iv.meter.isHidden() {
            let above = if has_caption { &iv.caption } else { &title };
            c.push(iv.meter.topAnchor().constraintEqualToAnchor_constant(&above.bottomAnchor(), METER_GAP));
            c.push(iv.meter.leadingAnchor().constraintEqualToAnchor(&title.leadingAnchor()));
            c.push(iv.meter.trailingAnchor().constraintEqualToAnchor(&self.trailingAnchor()));
        }
        c.push(iv.actions.trailingAnchor().constraintEqualToAnchor(&self.trailingAnchor()));
        c.push(iv.actions.centerYAnchor().constraintEqualToAnchor(&self.centerYAnchor()));
        let buttons = iv.buttons.borrow();
        let mut previous: Option<&NSButton> = None;
        for (b, _) in buttons.iter() {
            c.push(b.centerYAnchor().constraintEqualToAnchor(&iv.actions.centerYAnchor()));
            c.push(b.topAnchor().constraintGreaterThanOrEqualToAnchor(&iv.actions.topAnchor()));
            match previous {
                Some(p) => c.push(
                    b.leadingAnchor().constraintEqualToSystemSpacingAfterAnchor_multiplier(&p.trailingAnchor(), 1.),
                ),
                None => c.push(b.leadingAnchor().constraintEqualToAnchor(&iv.actions.leadingAnchor())),
            }
            previous = Some(b);
        }
        match previous {
            Some(p) => c.push(p.trailingAnchor().constraintEqualToAnchor(&iv.actions.trailingAnchor())),
            None => c.push(iv.actions.widthAnchor().constraintEqualToConstant(0.)),
        }
        let end = if iv.badge.isHidden() {
            &*iv.actions as &NSView
        } else {
            c.push(iv.badge.centerYAnchor().constraintEqualToAnchor(&title.centerYAnchor()));
            c.push(if buttons.is_empty() {
                iv.badge.trailingAnchor().constraintEqualToAnchor(&iv.actions.leadingAnchor())
            } else {
                iv.actions
                    .leadingAnchor()
                    .constraintEqualToSystemSpacingAfterAnchor_multiplier(&iv.badge.trailingAnchor(), 1.)
            });
            &iv.badge
        };
        c.push(
            end.leadingAnchor()
                .constraintGreaterThanOrEqualToSystemSpacingAfterAnchor_multiplier(&title.trailingAnchor(), 1.),
        );
        if iv.separator.get() {
            iv.rule
                .setContentHuggingPriority_forOrientation(1., objc2_app_kit::NSLayoutConstraintOrientation::Horizontal);
            c.push(iv.rule.centerYAnchor().constraintEqualToAnchor(&self.centerYAnchor()));
            c.push(iv.rule.trailingAnchor().constraintEqualToAnchor(&self.trailingAnchor()));
            c.push(iv.rule.widthAnchor().constraintGreaterThanOrEqualToConstant(12.));
            c.push(if title.isHidden() {
                iv.rule.leadingAnchor().constraintEqualToAnchor(&self.leadingAnchor())
            } else {
                iv.rule
                    .leadingAnchor()
                    .constraintEqualToSystemSpacingAfterAnchor_multiplier(&title.trailingAnchor(), 1.)
            });
        }
        let _ = section;
        NSLayoutConstraint::activateConstraints(&NSArray::from_retained_slice(&c));
        *iv.constraints.borrow_mut() = c;
    }
}

define_class!(
    /// The empty state: icon, title and description centred in the list.
    // SAFETY: as above.
    #[unsafe(super(NSView, NSResponder))]
    #[thread_kind = MainThreadOnly]
    struct NdSourceEmpty;

    impl NdSourceEmpty {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        // Clicks reach the list below.
        #[unsafe(method_id(hitTest:))]
        fn hit_test(&self, _point: objc2_foundation::NSPoint) -> Option<Retained<NSView>> {
            None
        }
    }
);

pub(crate) struct SourceTreeNative {
    pub scroll: Retained<NSScrollView>,
    outline: Retained<NSOutlineView>,
    source: Retained<NdSourceTree>,
    empty: Retained<NSView>,
    empty_title: Retained<NSTextField>,
    empty_description: Retained<NSTextField>,
    empty_icon: Retained<NSImageView>,
    /// Marks where a drag over the list would land.
    slot_line: Retained<NSView>,
    props: SourceTreeProps,
    /// The objects of rows the last update removed: the outline holds its items unretained and
    /// may still touch them while their rows animate out.
    retired: Vec<Retained<NSString>>,
    /// Scrolls the list while a drag rests at its edge.
    autoscroll: Rc<RefCell<Option<Retained<NSTimer>>>>,
}

impl Drop for SourceTreeNative {
    fn drop(&mut self) {
        if self.source.ivars().shared.dragging.get() {
            // The outline first: it holds its rows' objects unretained.
            let held = (self.outline.clone(), self.source.clone(), std::mem::take(&mut self.retired));
            crate::events::after_drag(move || drop(held));
        }
    }
}

/// Scrolls `outline` when `p` (its coordinates) is within [`AUTOSCROLL_EDGE`] of the visible
/// rows' top or bottom, faster the closer it is. False when `p` is clear of both edges.
fn edge_scroll(outline: &NSOutlineView, p: NSPoint) -> bool {
    let visible = outline.visibleRect();
    let (top, bottom) = (visible.origin.y, visible.origin.y + visible.size.height);
    let push = if p.y < top + AUTOSCROLL_EDGE {
        -(top + AUTOSCROLL_EDGE - p.y).min(AUTOSCROLL_EDGE)
    } else if p.y > bottom - AUTOSCROLL_EDGE {
        (p.y - (bottom - AUTOSCROLL_EDGE)).min(AUTOSCROLL_EDGE)
    } else {
        return false;
    };
    outline.scrollPoint(NSPoint::new(visible.origin.x, top + push / AUTOSCROLL_EDGE * AUTOSCROLL_STEP));
    true
}

impl SourceTreeNative {
    pub fn new(mtm: MainThreadMarker, emit: Emit, wake: Wake, props: &SourceTreeProps) -> Self {
        let shared = Rc::new(Shared {
            data: RefCell::default(),
            emit,
            wake,
            programmatic: Cell::new(false),
            row_menus: Cell::new(props.row_menus),
            editor: RefCell::default(),
            dragging: Cell::new(false),
        });
        let outline: Retained<NSOutlineView> = Retained::into_super(NdOutlineView::new(mtm, shared.clone()));
        outline.setStyle(NSTableViewStyle::SourceList);
        // A table made in code starts at the custom 24 pt row; the default style follows the
        // sidebar icon size in System Settings, as Finder's and Notes' sidebars do.
        outline.setRowSizeStyle(NSTableViewRowSizeStyle::Default);
        outline.setHeaderView(None);
        let column = NSTableColumn::initWithIdentifier(NSTableColumn::alloc(mtm), &NSString::from_str("nd.source"));
        outline.addTableColumn(&column);
        unsafe { outline.setOutlineTableColumn(Some(&column)) };
        outline.setFloatsGroupRows(false);
        // Outside a sidebar pane the source list style paints its own grey slab; the tree shows
        // whatever it sits on, and a sidebar pane brings the material itself.
        outline.setBackgroundColor(&NSColor::clearColor());
        let source = NdSourceTree::alloc(mtm).set_ivars(SourceIvars { shared });
        let source: Retained<NdSourceTree> = unsafe { msg_send![super(source), init] };
        unsafe {
            outline.setDataSource(Some(ProtocolObject::from_ref(&*source)));
            outline.setDelegate(Some(ProtocolObject::from_ref(&*source)));
            outline.setTarget(Some(&source));
            outline.setDoubleAction(Some(sel!(rowDoubleClicked:)));
        }
        let scroll = NSScrollView::new(mtm);
        scroll.setDocumentView(Some(&outline));
        scroll.setDrawsBackground(false);
        // Finder's sidebar: an overlay scroller where the system setting asks for one, and a
        // legacy scroller (a mouse attached) only while the rows overflow.
        scroll.setAutohidesScrollers(true);
        scroll.setDrawsBackground(false);

        let empty: Retained<NdSourceEmpty> =
            unsafe { msg_send![NdSourceEmpty::alloc(mtm), initWithFrame: NSRect::ZERO] };
        let empty: Retained<NSView> = Retained::into_super(empty);
        let empty_icon = NSImageView::new(mtm);
        empty_icon.setContentTintColor(Some(&NSColor::tertiaryLabelColor()));
        let empty_title = NSTextField::labelWithString(&NSString::new(), mtm);
        empty_title.setTextColor(Some(&NSColor::secondaryLabelColor()));
        empty_title.setAlignment(objc2_app_kit::NSTextAlignment::Center);
        let empty_description = NSTextField::wrappingLabelWithString(&NSString::new(), mtm);
        empty_description.setTextColor(Some(&NSColor::tertiaryLabelColor()));
        empty_description.setFont(Some(&NSFont::systemFontOfSize(NSFont::smallSystemFontSize())));
        empty_description.setAlignment(objc2_app_kit::NSTextAlignment::Center);
        for v in [&*empty_icon as &NSView, &empty_title, &empty_description] {
            v.setTranslatesAutoresizingMaskIntoConstraints(false);
            empty.addSubview(v);
        }
        NSLayoutConstraint::activateConstraints(&NSArray::from_retained_slice(&[
            empty_title.centerXAnchor().constraintEqualToAnchor(&empty.centerXAnchor()),
            empty_title.centerYAnchor().constraintEqualToAnchor(&empty.centerYAnchor()),
            empty_title.widthAnchor().constraintLessThanOrEqualToAnchor(&empty.widthAnchor()),
            empty_icon.centerXAnchor().constraintEqualToAnchor(&empty.centerXAnchor()),
            empty_title
                .topAnchor()
                .constraintEqualToSystemSpacingBelowAnchor_multiplier(&empty_icon.bottomAnchor(), 1.),
            empty_description.centerXAnchor().constraintEqualToAnchor(&empty.centerXAnchor()),
            empty_description
                .topAnchor()
                .constraintEqualToSystemSpacingBelowAnchor_multiplier(&empty_title.bottomAnchor(), 1.),
            empty_description.widthAnchor().constraintLessThanOrEqualToAnchor(&empty.widthAnchor()),
        ]));
        empty.setAutoresizingMask(
            objc2_app_kit::NSAutoresizingMaskOptions::ViewWidthSizable
                | objc2_app_kit::NSAutoresizingMaskOptions::ViewHeightSizable,
        );
        empty.setHidden(true);
        scroll.addSubview(&empty);

        let slot_line = NSView::new(mtm);
        slot_line.setWantsLayer(true);
        if let Some(layer) = slot_line.layer() {
            layer.setBackgroundColor(Some(&NSColor::controlAccentColor().CGColor()));
        }
        slot_line.setHidden(true);
        outline.addSubview(&slot_line);
        // Option leaves only a copy of these: without one, AppKit would refuse the drop.
        let local = NSDragOperation::Copy | NSDragOperation::Move | NSDragOperation::Generic;
        outline.setDraggingSourceOperationMask_forLocal(local, true);
        outline.setDraggingSourceOperationMask_forLocal(NSDragOperation::None, false);

        let mut this = Self {
            scroll,
            outline,
            source,
            empty,
            empty_title,
            empty_description,
            empty_icon,
            slot_line,
            props: props.clone(),
            retired: Vec::new(),
            autoscroll: Rc::default(),
        };
        this.fit(props.fit_rows);
        this.reload(props);
        this
    }

    pub fn view(&self) -> &NSView {
        &self.scroll
    }

    /// A list that fits its rows has no scroller, does not rubber-band and takes no insets
    /// from the toolbar above (it sits at the pane's foot), so its height is its rows'.
    fn fit(&self, fit: bool) {
        self.scroll.setHasVerticalScroller(!fit);
        self.scroll.setAutomaticallyAdjustsContentInsets(!fit);
        if fit {
            self.scroll.setContentInsets(objc2_foundation::NSEdgeInsets { top: 0., left: 0., bottom: 0., right: 0. });
        }
        self.scroll.setVerticalScrollElasticity(if fit {
            objc2_app_kit::NSScrollElasticity::None
        } else {
            objc2_app_kit::NSScrollElasticity::Automatic
        });
    }

    /// The height of the rows, for a list that fits them; nothing otherwise, so layout gives it
    /// the room its style asks for.
    pub fn measure(&self) -> nd_core::Size {
        if !self.props.fit_rows {
            return nd_core::Size::default();
        }
        let rows = self.outline.numberOfRows();
        let content = if rows > 0 {
            let last = self.outline.rectOfRow(rows - 1);
            last.origin.y + last.size.height
        } else {
            0.
        };
        nd_core::Size { width: 0., height: content.ceil() as f32 }
    }

    pub fn outline(&self) -> &NSOutlineView {
        &self.outline
    }

    /// The object the outline tracks `id` by, for tests of identity across updates.
    pub fn item(&self, id: &str) -> Option<Retained<NSString>> {
        self.shared().data.borrow().objects.get(id).cloned()
    }

    fn shared(&self) -> &Rc<Shared> {
        &self.source.ivars().shared
    }

    /// Takes the app's editor (`None` once the app drops it) and lays it over its row.
    pub fn set_editor(&self, editor: Option<Retained<NSView>>) {
        let old = self.shared().editor.replace(editor);
        if let Some(old) = old
            && let Some(cell) = unsafe { old.superview() }.and_then(|s| s.downcast::<NdSourceCell>().ok())
        {
            cell.set_editor(None);
        }
        self.place_editor();
    }

    /// Puts the editor in the editing row's cell, or takes it out when no row is editing.
    fn place_editor(&self) {
        let shared = self.shared();
        let Some(editor) = shared.editor.borrow().clone() else { return };
        let editing = shared.data.borrow().editing.clone();
        let row = editing.and_then(|id| self.item(&id)).map(|item| unsafe { self.outline.rowForItem(Some(&item)) });
        let held = unsafe { editor.superview() }.and_then(|s| s.downcast::<NdSourceCell>().ok());
        let target = row
            .filter(|&r| r >= 0)
            .and_then(|r| self.outline.viewAtColumn_row_makeIfNecessary(0, r, true))
            .and_then(|v| v.downcast::<NdSourceCell>().ok());
        if let Some(held) = held.filter(|h| target.as_ref().is_none_or(|t| !std::ptr::eq(&**h, &**t))) {
            held.set_editor(None);
        }
        if let Some(target) = target {
            target.set_editor(Some(&editor));
        }
    }

    pub fn update(&mut self, props: &SourceTreeProps) {
        if props.fit_rows != self.props.fit_rows {
            self.props.fit_rows = props.fit_rows;
            self.fit(props.fit_rows);
        }
        self.props.row_menus = props.row_menus;
        self.shared().row_menus.set(props.row_menus);
        if props.nodes != self.props.nodes
            || props.actions != self.props.actions
            || props.action_visibility != self.props.action_visibility
        {
            self.reload(props);
        } else if props.selected != self.props.selected {
            self.props.selected = props.selected.clone();
            self.select();
        }
        if props.empty != self.props.empty {
            self.props.empty = props.empty.clone();
            self.update_empty();
        }
        // After any reload too: a reloaded row's cell may be a new one.
        self.props.editing = props.editing.clone();
        self.shared().data.borrow_mut().editing = props.editing.clone();
        self.place_editor();
        if props.drag_kind != self.props.drag_kind || props.accepts != self.props.accepts {
            self.props.drag_kind = props.drag_kind.clone();
            self.props.accepts = props.accepts.clone();
            self.shared().data.borrow_mut().drag_kind = props.drag_kind.clone();
        }
    }

    /// Scrolls the list while a drag rests at its edge (see [`edge_scroll`]). The window is the
    /// drag destination, so the outline view's own drag autoscroll never runs, and AppKit only
    /// reports a drag when the pointer moves; a timer carries the scroll on, reporting the drag
    /// after each step, until the pointer leaves the edge or the button goes up.
    fn autoscroll(&self, p: NSPoint) {
        if self.props.fit_rows || self.autoscroll.borrow().is_some() || !edge_scroll(&self.outline, p) {
            return;
        }
        let outline = objc2::rc::Weak::from_retained(&self.outline);
        let ticking = self.autoscroll.clone();
        let block = block2::RcBlock::new(move |timer: std::ptr::NonNull<NSTimer>| {
            let held = NSEvent::pressedMouseButtons() & 1 != 0;
            let window = outline.load().and_then(|o| Some((o.window()?, o)));
            let scrolled = held
                && window.as_ref().is_some_and(|(w, o)| {
                    edge_scroll(o, o.convertPoint_fromView(w.mouseLocationOutsideOfEventStream(), None))
                });
            if !scrolled {
                unsafe { timer.as_ref() }.invalidate();
                ticking.borrow_mut().take();
            } else if let Some(w) = window.as_ref().and_then(|(w, _)| w.downcast_ref::<crate::NdWindow>()) {
                // The rows under the pointer moved: report the drag again so the slot follows.
                w.drag_rested();
            }
        });
        // SAFETY: the timer runs on the main run loop it is added to, the thread the block came from.
        let timer = unsafe { NSTimer::timerWithTimeInterval_repeats_block(AUTOSCROLL_TICK, true, &block) };
        unsafe { NSRunLoop::mainRunLoop().addTimer_forMode(&timer, NSRunLoopCommonModes) };
        *self.autoscroll.borrow_mut() = Some(timer);
    }

    fn stop_autoscroll(&self) {
        if let Some(timer) = self.autoscroll.borrow_mut().take() {
            timer.invalidate();
        }
    }

    /// Where a drag at `at` (window points, top-left origin) would land, with the slot line
    /// shown there; `None` hides the line.
    pub fn drop_slot(&self, at: Option<nd_core::Point>) -> Option<DropSlot> {
        let Some(at) = at else {
            self.slot_line.setHidden(true);
            self.stop_autoscroll();
            return None;
        };
        let window = self.outline.window()?;
        let height = window.contentView().map_or(0., |v| v.frame().size.height);
        let in_window = NSPoint::new(f64::from(at.x), height - f64::from(at.y));
        self.autoscroll(self.outline.convertPoint_fromView(in_window, None));
        let p = self.outline.convertPoint_fromView(in_window, None);
        let rows = self.outline.numberOfRows();
        let row = if p.y < 0. { 0 } else { self.outline.rowAtPoint(p) };
        let data = self.shared().data.borrow();
        let visible = data.index.visible(&data.nodes);
        let onto = (row >= 0 && row < rows)
            .then(|| {
                let rect = self.outline.rectOfRow(row);
                let i = data.node_index(self.outline.itemAtRow(row).as_deref())?;
                let fraction = ((p.y - rect.origin.y) / rect.size.height.max(1.)) as f32;
                self.props.lands_on(i, fraction).then_some((i, rect))
            })
            .flatten();
        if let Some(layer) = self.slot_line.layer() {
            let accent = NSColor::controlAccentColor().CGColor();
            layer.setBackgroundColor(if onto.is_some() { None } else { Some(&accent) });
            layer.setBorderWidth(if onto.is_some() { 2. } else { 0. });
            layer.setBorderColor(Some(&accent));
        }
        if let Some((i, rect)) = onto {
            let at = visible.iter().position(|(v, _)| *v == i);
            let between = data.index.drop_slot(&data.nodes, &visible, at, true);
            self.slot_line.setFrame(rect);
            if let Some(layer) = self.slot_line.layer() {
                layer.setCornerRadius(4.); // nd-lint: allow, NSOutlineView's drop-on ring
            }
            self.outline.addSubview(&self.slot_line);
            self.slot_line.setHidden(false);
            return Some(DropSlot { on: Some(data.nodes[i].id.clone()), ..between });
        }
        let (slot, line_y, line_x) = if row < 0 || row >= rows {
            let last = rows - 1;
            let y = if last >= 0 {
                self.outline.rectOfRow(last).origin.y + self.outline.rectOfRow(last).size.height
            } else {
                0.
            };
            (data.index.drop_slot(&data.nodes, &visible, None, false), y, 0.)
        } else {
            let rect = self.outline.rectOfRow(row);
            let upper = p.y < rect.origin.y + rect.size.height / 2.;
            let node = data.node_index(self.outline.itemAtRow(row).as_deref());
            let at = node.and_then(|i| visible.iter().position(|(v, _)| *v == i));
            let slot = data.index.drop_slot(&data.nodes, &visible, at, upper);
            let below = !upper || node.is_some_and(|i| data.nodes[i].section);
            let y = if below { rect.origin.y + rect.size.height } else { rect.origin.y };
            let x = self.outline.frameOfCellAtColumn_row(0, row).origin.x;
            (slot, y, x)
        };
        let width = self.outline.bounds().size.width;
        let thickness = 2.; // nd-lint: allow, matches NSTableView's own drop indicator
        self.slot_line.setFrame(NSRect::new(
            NSPoint::new(line_x, line_y - thickness / 2.),
            NSSize::new((width - line_x).max(0.), thickness),
        ));
        if let Some(layer) = self.slot_line.layer() {
            layer.setCornerRadius(thickness / 2.);
        }
        // Above the row views the outline adds as it scrolls.
        self.outline.addSubview(&self.slot_line);
        self.slot_line.setHidden(false);
        Some(slot)
    }

    fn reload(&mut self, props: &SourceTreeProps) {
        self.props = props.clone();
        let shared = self.shared().clone();
        let diff = {
            let data = shared.data.borrow();
            let on_screen = !data.nodes.is_empty() && self.outline.window().is_some();
            on_screen.then(|| RowDiff::between(&data.nodes, &data.index, &props.nodes)).flatten()
        };
        self.retired = match &diff {
            Some(diff) => {
                let data = shared.data.borrow();
                diff.retired.iter().filter_map(|id| data.objects.get(id).cloned()).collect()
            }
            None => Vec::new(),
        };
        shared.data.borrow_mut().set(props);
        shared.programmatic.set(true);
        match diff {
            Some(diff) => self.apply(&diff),
            None => self.outline.reloadData(),
        }
        // Parent first, in list order: a child expands only once its parent's rows exist.
        let order: Vec<(Retained<NSString>, bool)> = {
            let data = shared.data.borrow();
            data.index.visible_all().into_iter().map(|i| (data.object(i), data.nodes[i].expanded)).collect()
        };
        for (object, expanded) in order {
            let any: &AnyObject = &object;
            if expanded {
                unsafe { self.outline.expandItem(Some(any)) };
            } else {
                unsafe { self.outline.collapseItem(Some(any)) };
            }
        }
        shared.programmatic.set(false);
        self.select_now(true);
        // Row views outlive a reload of unchanged rows and keep the visibility they were made with.
        for r in 0..self.outline.numberOfRows() {
            let row = self.outline.rowViewAtRow_makeIfNecessary(r, false);
            if let Some(row) = row.and_then(|v| v.downcast::<NdSourceRowView>().ok()) {
                row.ivars().visibility.set(props.action_visibility);
                row.refresh_actions();
            }
        }
        self.update_empty();
    }

    /// Removes and inserts rows as `diff` says, sliding them in and out as Finder's sidebar
    /// does (a fade alone under Reduce Motion), then redraws the rows whose content changed.
    fn apply(&self, diff: &RowDiff) {
        let reduce = objc2_app_kit::NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion();
        let (out, into) = if reduce {
            (NSTableViewAnimationOptions::EffectFade, NSTableViewAnimationOptions::EffectFade)
        } else {
            (
                NSTableViewAnimationOptions::EffectFade | NSTableViewAnimationOptions::SlideUp,
                NSTableViewAnimationOptions::EffectFade | NSTableViewAnimationOptions::SlideDown,
            )
        };
        let shared = self.shared();
        let parent =
            |id: &Option<SharedString>| id.as_ref().and_then(|id| shared.data.borrow().objects.get(id).cloned());
        self.outline.beginUpdates();
        for (id, rows) in &diff.removed {
            let p = parent(id);
            let p: Option<&AnyObject> = p.as_deref().map(|o| o as &AnyObject);
            unsafe { self.outline.removeItemsAtIndexes_inParent_withAnimation(&index_set(rows), p, out) };
        }
        for (id, rows) in &diff.inserted {
            let p = parent(id);
            let p: Option<&AnyObject> = p.as_deref().map(|o| o as &AnyObject);
            unsafe { self.outline.insertItemsAtIndexes_inParent_withAnimation(&index_set(rows), p, into) };
        }
        self.outline.endUpdates();
        let mut rows = Vec::new();
        for id in &diff.changed {
            let Some(object) = shared.data.borrow().objects.get(id).cloned() else { continue };
            unsafe { self.outline.reloadItem(Some(&object)) };
            let row = unsafe { self.outline.rowForItem(Some(&object)) };
            if let Ok(row) = usize::try_from(row) {
                rows.push(row);
            }
        }
        if !rows.is_empty() {
            self.outline.noteHeightOfRowsWithIndexesChanged(&index_set(&rows));
        }
    }

    fn update_empty(&self) {
        let empty = self.shared().data.borrow().nodes.is_empty();
        let state = self.props.empty.as_ref().filter(|_| empty);
        self.empty.setHidden(state.is_none());
        if let Some(state) = state {
            self.empty.setFrame(self.scroll.bounds());
            self.empty_title.setStringValue(&NSString::from_str(&state.title));
            let description = state.description.as_deref().unwrap_or("");
            self.empty_description.setStringValue(&NSString::from_str(description));
            self.empty_description.setHidden(description.is_empty());
            let image = state.icon.and_then(|i| crate::icons::symbol(i.lucide()));
            self.empty_icon.setHidden(image.is_none());
            self.empty_icon.setImage(image.as_deref());
        }
    }

    fn select(&self) {
        self.select_now(false);
    }

    fn select_now(&self, force: bool) {
        let shared = self.shared();
        let current = shared.key_of(self.outline.itemAtRow(self.outline.selectedRow()).as_deref());
        let wanted = self.props.selected.clone();
        if current == wanted && !force {
            return;
        }
        shared.programmatic.set(true);
        let object = wanted.as_ref().and_then(|k| shared.data.borrow().objects.get(k).cloned());
        let row = object.map(|o| unsafe { self.outline.rowForItem(Some(&o)) }).filter(|r| *r >= 0);
        match row {
            Some(row) => {
                self.outline.selectRowIndexes_byExtendingSelection(&NSIndexSet::indexSetWithIndex(row as usize), false)
            }
            None => unsafe { self.outline.deselectAll(None) },
        }
        shared.programmatic.set(false);
    }

    /// The empty state's title while it shows.
    pub fn empty_title(&self) -> Option<String> {
        (!self.empty.isHidden()).then(|| self.empty_title.stringValue().to_string())
    }

    /// Selects row `id` as a click on it would, reporting the selection; false when it takes none.
    pub fn select_row(&self, id: &str) -> bool {
        let Some(object) = self.item(id) else { return false };
        let any: &AnyObject = &object;
        let selectable = {
            let data = self.shared().data.borrow();
            data.node_index(Some(any)).is_some_and(|i| data.nodes[i].selectable && !data.nodes[i].section)
        };
        let row = unsafe { self.outline.rowForItem(Some(&object)) };
        if !selectable || row < 0 {
            return false;
        }
        self.outline.selectRowIndexes_byExtendingSelection(&NSIndexSet::indexSetWithIndex(row as usize), false);
        true
    }

    /// Clicks action `action` on row `id`'s cell as its button would, for automation.
    pub fn click_action(&self, id: &str, action: &str) -> bool {
        let Some(object) = self.item(id) else { return false };
        let row = unsafe { self.outline.rowForItem(Some(&object)) };
        if row < 0 {
            return false;
        }
        let Some(cell) =
            self.outline.viewAtColumn_row_makeIfNecessary(0, row, true).and_then(|v| v.downcast::<NdSourceCell>().ok())
        else {
            return false;
        };
        let button = cell.ivars().buttons.borrow().iter().find(|(_, a)| a == action).map(|(b, _)| b.clone());
        let Some(button) = button else { return false };
        cell.fire(&button);
        true
    }

    /// Where each row and each shown action button is, in `content`'s coordinates, as part
    /// bounds by key path (`<row>`, `<row>.<action>`). Rows scrolled out of the clip view keep
    /// their place; rows inside a closed item are not rows and are left out.
    pub fn part_rects(&self, content: &NSView) -> Vec<(String, nd_core::Rect)> {
        let rect = |r: NSRect| {
            nd_core::Rect::new(r.origin.x as f32, r.origin.y as f32, r.size.width as f32, r.size.height as f32)
        };
        let shared = self.shared();
        let mut parts = Vec::new();
        for row in 0..self.outline.numberOfRows() {
            let Some(id) = shared.key_of(self.outline.itemAtRow(row).as_deref()) else { continue };
            let frame = content.convertRect_fromView(self.outline.rectOfRow(row), Some(&self.outline));
            parts.push((id.to_string(), rect(frame)));
            let Some(cell) = self
                .outline
                .viewAtColumn_row_makeIfNecessary(0, row, false)
                .and_then(|v| v.downcast::<NdSourceCell>().ok())
            else {
                continue;
            };
            for (button, action) in cell.ivars().buttons.borrow().iter() {
                if button.isHidden() || button.alphaValue() == 0. {
                    continue;
                }
                let frame = content.convertRect_fromView(button.bounds(), Some(button));
                parts.push((format!("{id}.{action}"), rect(frame)));
            }
        }
        parts
    }

    /// Whether row `id` shows its spinner, and its title's alpha.
    pub fn row_look(&self, id: &str) -> Option<(bool, f64)> {
        let object = self.item(id)?;
        let row = unsafe { self.outline.rowForItem(Some(&object)) };
        let cell = self.outline.viewAtColumn_row_makeIfNecessary(0, row, false)?.downcast::<NdSourceCell>().ok()?;
        Some((cell.spinning(), cell.title().alphaValue()))
    }

    /// Alpha of row `id`'s action buttons: 0 while hidden for hover.
    pub fn action_alpha(&self, id: &str) -> Vec<f64> {
        let Some(object) = self.item(id) else { return Vec::new() };
        let row = unsafe { self.outline.rowForItem(Some(&object)) };
        if row < 0 {
            return Vec::new();
        }
        self.outline
            .viewAtColumn_row_makeIfNecessary(0, row, false)
            .and_then(|v| v.downcast::<NdSourceCell>().ok())
            .map(|c| c.ivars().buttons.borrow().iter().map(|(b, _)| b.alphaValue()).collect())
            .unwrap_or_default()
    }

    /// Shows row `id`'s actions as a pointer entering it would.
    pub fn hover(&self, id: &str, inside: bool) {
        let Some(object) = self.item(id) else { return };
        let row = unsafe { self.outline.rowForItem(Some(&object)) };
        if row < 0 {
            return;
        }
        if let Some(view) = self.outline.rowViewAtRow_makeIfNecessary(row, false)
            && let Some(row_view) = view.downcast_ref::<NdSourceRowView>()
        {
            row_view.show_actions(inside);
        }
    }
}

fn index_set(rows: &[usize]) -> Retained<objc2_foundation::NSMutableIndexSet> {
    let set = objc2_foundation::NSMutableIndexSet::new();
    for &row in rows {
        set.addIndex(row);
    }
    set
}

/// A nodes update that only adds and removes rows, per parent (`None` for the roots): removals
/// by position among the old children, insertions by position among the new.
#[derive(Debug, Default, PartialEq)]
struct RowDiff {
    removed: Vec<(Option<SharedString>, Vec<usize>)>,
    inserted: Vec<(Option<SharedString>, Vec<usize>)>,
    /// Rows in both whose own content changed.
    changed: Vec<SharedString>,
    /// Every removed id, its subtree included.
    retired: Vec<SharedString>,
}

impl RowDiff {
    /// `None` when the update moves or reorders a row, or gives a parent its first child or
    /// takes its last (its disclosure changes): a reload shows those.
    fn between(old: &[SourceNode], old_index: &SourceIndex, new: &[SourceNode]) -> Option<Self> {
        let new_index = SourceIndex::new(new);
        let mut diff = Self::default();
        let kids = |nodes: &[SourceNode], index: &SourceIndex, parent: Option<usize>| -> Vec<SharedString> {
            let list = parent.map_or(&index.roots, |p| &index.children[p]);
            list.iter().map(|&i| nodes[i].id.clone()).collect()
        };
        let mut parents: Vec<(Option<SharedString>, Option<usize>, Option<usize>)> = vec![(None, None, None)];
        for (i, node) in old.iter().enumerate() {
            if old_index.by_id.get(&node.id) == Some(&i)
                && let Some(&j) = new_index.by_id.get(&node.id)
            {
                parents.push((Some(node.id.clone()), Some(i), Some(j)));
            }
        }
        for (id, i, j) in parents {
            let before = kids(old, old_index, i);
            let after = kids(new, &new_index, j);
            if id.is_some() && before.is_empty() != after.is_empty() {
                return None;
            }
            let kept_before: Vec<&SharedString> = before.iter().filter(|k| after.contains(k)).collect();
            let kept_after: Vec<&SharedString> = after.iter().filter(|k| before.contains(k)).collect();
            if kept_before != kept_after {
                return None;
            }
            let removed: Vec<usize> = (0..before.len()).filter(|&r| !after.contains(&before[r])).collect();
            let inserted: Vec<usize> = (0..after.len()).filter(|&r| !before.contains(&after[r])).collect();
            for &r in &removed {
                // Somewhere else in the new list: a move.
                if new_index.by_id.contains_key(&before[r]) {
                    return None;
                }
                let mut stack = vec![old_index.by_id[&before[r]]];
                while let Some(n) = stack.pop() {
                    diff.retired.push(old[n].id.clone());
                    stack.extend(&old_index.children[n]);
                }
            }
            if inserted.iter().any(|&r| old_index.by_id.contains_key(&after[r])) {
                return None;
            }
            if let (Some(i), Some(j)) = (i, j) {
                if old[i].has_children != new[j].has_children {
                    return None;
                }
                let same = SourceNode { expanded: new[j].expanded, ..old[i].clone() };
                if same != new[j] {
                    diff.changed.push(new[j].id.clone());
                }
            }
            if !removed.is_empty() {
                diff.removed.push((id.clone(), removed));
            }
            if !inserted.is_empty() {
                diff.inserted.push((id, inserted));
            }
        }
        Some(diff)
    }
}

trait VisibleAll {
    fn visible_all(&self) -> Vec<usize>;
}

impl VisibleAll for SourceIndex {
    /// Every node, parents before children, siblings in list order.
    fn visible_all(&self) -> Vec<usize> {
        fn walk(index: &SourceIndex, i: usize, out: &mut Vec<usize>) {
            out.push(i);
            for &c in &index.children[i] {
                walk(index, c, out);
            }
        }
        let mut out = Vec::new();
        for &r in &self.roots {
            walk(self, r, &mut out);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use nd_components::source_node;

    use super::*;

    fn diff(old: &[SourceNode], new: &[SourceNode]) -> Option<RowDiff> {
        RowDiff::between(old, &SourceIndex::new(old), new)
    }

    #[test]
    fn an_added_and_a_removed_row_animate_in_their_parent() {
        let old = [source_node("f", "Folders"), source_node("a", "A").parent("f"), source_node("b", "B").parent("f")];
        let new = [source_node("f", "Folders"), source_node("b", "B").parent("f"), source_node("c", "C").parent("f")];
        let d = diff(&old, &new).expect("rows only come and go");
        assert_eq!(d.removed, vec![(Some("f".into()), vec![0])]);
        assert_eq!(d.inserted, vec![(Some("f".into()), vec![1])]);
        assert_eq!(d.retired, vec![SharedString::from("a")]);
        assert!(d.changed.is_empty());
    }

    #[test]
    fn a_retitled_row_redraws_and_a_reorder_reloads() {
        let old = [source_node("a", "A"), source_node("b", "B")];
        let renamed = [source_node("a", "A2"), source_node("b", "B")];
        assert_eq!(diff(&old, &renamed).map(|d| d.changed), Some(vec![SharedString::from("a")]));
        let swapped = [source_node("b", "B"), source_node("a", "A")];
        assert_eq!(diff(&old, &swapped), None);
    }

    #[test]
    fn a_move_or_a_first_child_reloads() {
        let old = [source_node("p", "P"), source_node("q", "Q"), source_node("a", "A").parent("p")];
        let moved = [source_node("p", "P"), source_node("q", "Q"), source_node("a", "A").parent("q")];
        assert_eq!(diff(&old, &moved), None);
        let emptied = [source_node("p", "P"), source_node("q", "Q")];
        assert_eq!(diff(&old, &emptied), None);
    }
}
