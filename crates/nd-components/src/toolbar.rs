//! `toolbar()`: the window's toolbar, as intent. On macOS an `NSToolbar` with system items
//! (`toggleSidebar`, the sidebar tracking separator, flexible space) and one `NSToolbarItem`
//! per app item whose view is the item's native view; the item is a layout boundary sized to
//! its content. On Windows and Linux the title row the skin draws.

use std::panic::Location;

use nd_ui::prelude::*;
use nd_ui::{ContainerElement, Key, NativeElement, StyleRefinement};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ToolbarDisplay {
    #[default]
    Automatic,
    IconOnly,
    IconAndLabel,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ToolbarProps {
    pub title: Option<SharedString>,
    pub display: ToolbarDisplay,
    /// The selected tab, for a toolbar of [`Toolbar::tab`]s (a settings window).
    pub selected_tab: Option<SharedString>,
    /// The window's title is not drawn in the toolbar: a window whose centre item says what it
    /// shows (Messages' conversation).
    pub hide_title: bool,
}

/// A selectable toolbar tab: a settings window's panes.
#[derive(Clone, Debug, PartialEq)]
pub struct ToolbarTabProps {
    pub id: SharedString,
    pub label: SharedString,
    pub icon: Option<crate::icon::Icon>,
}

/// Widget kind of a toolbar tab.
pub struct ToolbarTab;

/// The user picked a toolbar tab.
#[derive(Clone, Debug, PartialEq)]
pub struct TabSelected {
    pub id: SharedString,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ToolbarItemProps {
    /// Shown in the overflow menu and the customization sheet.
    pub label: Option<SharedString>,
    pub tooltip: Option<SharedString>,
    /// Sits at the leading edge, before the sidebar tracking separator: over the sidebar when
    /// there is one.
    pub leading: bool,
    /// Ends the sidebar's header, and the whole toolbar once the sidebar is shut.
    pub sidebar_end: bool,
    /// Kept in the middle of the toolbar whatever sits beside it (`centeredItemIdentifiers`).
    pub centered: bool,
    /// Starts the content's part of the toolbar, ahead of the title (`isNavigational`).
    pub navigation: bool,
    /// A search field that stays in the header on Linux instead of behind libadwaita's search
    /// toggle and bar.
    pub persistent: bool,
    /// Takes the room the row leaves and gives it back first when the row is short (a path
    /// bar), down to the item's own least width.
    pub flexible: bool,
    /// A search field that fills the sidebar's header while the sidebar is open, and is the
    /// content header's search once it is shut.
    pub sidebar_search: bool,
}

/// An item the OS draws and implements itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SystemItem {
    FlexibleSpace,
    Space,
    /// Collapses and expands the scaffold's sidebar.
    ToggleSidebar,
    ToggleInspector,
    /// Splits the toolbar over the sidebar's edge. Added automatically after the leading
    /// items when the window has a sidebar.
    SidebarTrackingSeparator,
    InspectorTrackingSeparator,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SystemItemProps {
    pub item: SystemItem,
}

/// A wrapper type naming the system item widget kind.
pub struct ToolbarSystemItem;

/// The widget kind of each app item's wrapper.
pub struct ToolbarItem;

#[track_caller]
pub fn system_item(item: SystemItem) -> AnyElement {
    let key = Key::Site(Location::caller());
    let props = SystemItemProps { item };
    let element = if item == SystemItem::ToggleSidebar {
        NativeElement::described::<ToolbarSystemItem>(key, props)
    } else {
        NativeElement::new::<ToolbarSystemItem>(key, props)
    };
    element.absolute().into_any_element()
}

impl nd_ui::semantics::WidgetSemantics for SystemItemProps {
    fn semantics(&self) -> nd_ui::semantics::Semantics {
        nd_ui::semantics::Semantics::new(nd_ui::Role::Button, "Toggle Sidebar")
    }
}

/// The system sidebar toggle.
#[track_caller]
pub fn toolbar_sidebar_toggle() -> AnyElement {
    system_item(SystemItem::ToggleSidebar)
}

pub struct Toolbar {
    root: ContainerElement<ToolbarProps>,
    count: usize,
}

#[track_caller]
pub fn toolbar() -> Toolbar {
    let root = ContainerElement::new::<Toolbar>(Key::Site(Location::caller()), ToolbarProps::default());
    // Out of the content's flow: on AppKit the items live in the window's toolbar, elsewhere
    // the scaffold places the row.
    Toolbar { root: root.absolute().top_0().left_0().flex().flex_row().items_center(), count: 0 }
}

impl Toolbar {
    fn push(mut self, item: impl IntoElement, props: ToolbarItemProps) -> Self {
        let key = Key::Id(format!("nd-toolbar-item-{}", self.count).into());
        self.count += 1;
        let wrapper = ContainerElement::new::<ToolbarItem>(key, props).flex().child(item);
        self.root = self.root.child(wrapper);
        self
    }

    pub fn item(self, item: impl IntoElement) -> Self {
        self.push(item, ToolbarItemProps::default())
    }

    /// An item with the label the overflow menu and customization show.
    pub fn labeled_item(self, label: impl Into<SharedString>, item: impl IntoElement) -> Self {
        self.push(item, ToolbarItemProps { label: Some(label.into()), ..ToolbarItemProps::default() })
    }

    /// Sits before the title: window controls embedded in the toolbar, a back button.
    pub fn leading(self, item: impl IntoElement) -> Self {
        self.push(item, ToolbarItemProps { leading: true, ..ToolbarItemProps::default() })
    }

    /// Ends the sidebar's part of the toolbar (an app's main menu). On Linux, where the header
    /// bar splits over the panes, it moves to the toolbar's trailing end when the sidebar shuts;
    /// Windows and macOS keep it with the leading items.
    pub fn sidebar_end(self, item: impl IntoElement) -> Self {
        self.push(item, ToolbarItemProps { leading: true, sidebar_end: true, ..ToolbarItemProps::default() })
    }

    /// Starts the content's part of the toolbar, ahead of the title: a compose or back button.
    pub fn navigation(self, item: impl IntoElement) -> Self {
        self.push(item, ToolbarItemProps { navigation: true, ..ToolbarItemProps::default() })
    }

    /// A `search_field` that always shows in the header. On Linux a toolbar's search field
    /// otherwise sits behind a toggle that opens libadwaita's search bar under the header;
    /// Windows and macOS keep it in the toolbar either way.
    pub fn persistent_search(self, field: impl IntoElement) -> Self {
        self.push(field, ToolbarItemProps { persistent: true, ..ToolbarItemProps::default() })
    }

    /// A `search_field` that heads the sidebar, such as a settings window's search. On Linux it
    /// always shows there, as wide as the header leaves it, and once the sidebar shuts the same
    /// field is behind the content header's search toggle, which stays open while it holds text.
    /// macOS keeps it over the sidebar, and Windows centres it in the title bar.
    pub fn sidebar_search(self, field: impl IntoElement) -> Self {
        let place = ToolbarItemProps { leading: true, flexible: true, ..ToolbarItemProps::default() };
        self.push(field, ToolbarItemProps { sidebar_search: true, ..place })
    }

    /// Takes the room the row leaves, and gives it back before any other item when the window
    /// narrows: a path bar or a location field. Its content keeps its own least width.
    pub fn flexible_item(self, item: impl IntoElement) -> Self {
        self.push(item, ToolbarItemProps { flexible: true, ..ToolbarItemProps::default() })
    }

    /// Kept in the middle of the window's toolbar: the conversation in a chat window.
    pub fn centered_item(self, item: impl IntoElement) -> Self {
        self.push(item, ToolbarItemProps { centered: true, ..ToolbarItemProps::default() })
    }

    /// Leaves the window's title out of the toolbar.
    pub fn hide_title(mut self) -> Self {
        self.root.props_mut().hide_title = true;
        self
    }

    pub fn title(mut self, title: impl Into<SharedString>) -> Self {
        self.root.props_mut().title = Some(title.into());
        self
    }

    pub fn display(mut self, display: ToolbarDisplay) -> Self {
        self.root.props_mut().display = display;
        self
    }

    /// Pushes the items after it to the trailing edge.
    #[track_caller]
    pub fn flexible_space(mut self) -> Self {
        self.root = self.root.child(system_item(SystemItem::FlexibleSpace));
        self
    }

    #[track_caller]
    pub fn space(mut self) -> Self {
        self.root = self.root.child(system_item(SystemItem::Space));
        self
    }

    #[track_caller]
    pub fn sidebar_toggle(mut self) -> Self {
        self.root = self.root.child(system_item(SystemItem::ToggleSidebar));
        self
    }

    /// A selectable tab with an icon and a label, as settings windows show. Controlled: the
    /// app sets [`Toolbar::selected_tab`] from [`TabSelected`].
    #[track_caller]
    pub fn tab(mut self, id: impl Into<SharedString>, label: impl Into<SharedString>, icon: crate::icon::Icon) -> Self {
        let id = id.into();
        let props = ToolbarTabProps { id: id.clone(), label: label.into(), icon: Some(icon) };
        let tab = NativeElement::new::<ToolbarTab>(Key::Id(format!("nd-tab-{id}").into()), props).absolute();
        self.root = self.root.child(tab);
        self
    }

    pub fn selected_tab(mut self, id: impl Into<SharedString>) -> Self {
        self.root.props_mut().selected_tab = Some(id.into());
        self
    }

    pub fn on_tab(mut self, handler: impl Fn(&TabSelected, &mut Window, &mut App) + 'static) -> Self {
        self.root = self.root.on(handler);
        self
    }

    /// The primary menu at the trailing edge, holding the app's menus where the platform has
    /// no menu bar (libadwaita's header bar menu, WinUI's "More" button). Nothing on macOS,
    /// where the menu bar holds them.
    pub fn primary_menu(self) -> Self {
        if cfg!(target_os = "macos") {
            return self;
        }
        let button = crate::controls::menu_button("nd-primary-menu", crate::icon::Icon::Menu, |mut menu, _, _| {
            menu.items = crate::menu::primary_menu_items();
            menu
        });
        self.item(crate::controls::ButtonExt::tooltip(button, "Main Menu"))
    }

    #[track_caller]
    pub fn inspector_toggle(mut self) -> Self {
        self.root = self.root.child(system_item(SystemItem::ToggleInspector));
        self
    }
}

impl Styled for Toolbar {
    fn style(&mut self) -> &mut StyleRefinement {
        self.root.style()
    }
}

impl IntoElement for Toolbar {
    fn into_any_element(self) -> AnyElement {
        self.root.into_any_element()
    }
}
