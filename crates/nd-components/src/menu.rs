//! Menus: the app's menu bar and context menus, built from actions so a menu item and its key
//! binding never disagree (ARCHITECTURE.md 3.3). macOS maps them to `NSMenu`; GPUI backends
//! draw them in the overlay stack.

use nd_gpui::gpui::{Action, SharedString};

use crate::icon::Icon;

/// An item the OS implements itself, placed where the platform expects it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MenuRole {
    About,
    Services,
    Hide,
    HideOthers,
    ShowAll,
    Quit,
    Undo,
    Redo,
    Cut,
    Copy,
    Paste,
    SelectAll,
    /// Close, Command-W: closes the key window as its close button does. The standard File
    /// menu ends with it.
    CloseWindow,
    Minimize,
    Zoom,
    BringAllToFront,
    ToggleFullScreen,
    /// Show Sidebar or Hide Sidebar, whichever applies, for a View menu. AppKit titles it from
    /// the window's split view; elsewhere it dispatches `nd::ToggleSidebar`.
    ToggleSidebar,
    /// The Find submenu of an Edit menu (Find, Find and Replace, Find Next, Find Previous, Use
    /// Selection for Find): AppKit's find bar over the text area that has focus. The standard
    /// Edit menu has it.
    Find,
    /// Bold and Italic for a Format menu: the focused styled text area's styler wraps the
    /// selection, as Command-B and Command-I do there.
    Bold,
    Italic,
}

pub enum MenuItem {
    Action {
        label: SharedString,
        action: Box<dyn Action>,
        icon: Option<Icon>,
        destructive: bool,
        enabled: bool,
        /// `None` for an item that is no toggle.
        checked: Option<bool>,
    },
    Submenu(Menu),
    Separator,
    Role(MenuRole),
    /// A row of small buttons: the quick reactions at the top of a message's menu, or cut, copy
    /// and paste as icons. The arrows move along it and Enter chooses, as on any other row. Where
    /// the platform draws the menu itself (macOS) it is a submenu titled `label`.
    Buttons {
        /// What the row is, for screen readers and the macOS submenu.
        label: SharedString,
        buttons: Vec<MenuButton>,
    },
}

/// What a [`MenuButton`] shows.
#[derive(Clone, Debug, PartialEq)]
pub enum MenuButtonFace {
    Icon(Icon),
    /// Text drawn at the size of an icon, meant for one emoji.
    Emoji(SharedString),
}

/// One button of a [`MenuItem::Buttons`] row.
pub struct MenuButton {
    /// Its name for screen readers, and its title in the macOS submenu.
    pub label: SharedString,
    pub face: MenuButtonFace,
    pub action: Box<dyn Action>,
    pub enabled: bool,
    /// Drawn filled when on: the reaction already given, the format in effect. `None` for a
    /// button that is no toggle.
    pub selected: Option<bool>,
}

impl MenuButton {
    pub fn icon(label: impl Into<SharedString>, icon: Icon, action: impl Action) -> Self {
        Self::new(label.into(), MenuButtonFace::Icon(icon), Box::new(action))
    }

    pub fn emoji(label: impl Into<SharedString>, emoji: impl Into<SharedString>, action: impl Action) -> Self {
        Self::new(label.into(), MenuButtonFace::Emoji(emoji.into()), Box::new(action))
    }

    fn new(label: SharedString, face: MenuButtonFace, action: Box<dyn Action>) -> Self {
        Self { label, face, action, enabled: true, selected: None }
    }

    pub fn enabled(mut self, on: bool) -> Self {
        self.enabled = on;
        self
    }

    /// Makes it a toggle, which screen readers hear as on or off.
    pub fn selected(mut self, on: bool) -> Self {
        self.selected = Some(on);
        self
    }

    fn duplicate(&self) -> Self {
        Self {
            label: self.label.clone(),
            face: self.face.clone(),
            action: self.action.boxed_clone(),
            enabled: self.enabled,
            selected: self.selected,
        }
    }
}

impl MenuItem {
    pub fn action(label: impl Into<SharedString>, action: impl Action) -> Self {
        MenuItem::Action {
            label: label.into(),
            action: Box::new(action),
            icon: None,
            destructive: false,
            enabled: true,
            checked: None,
        }
    }

    pub fn separator() -> Self {
        MenuItem::Separator
    }

    pub fn submenu(menu: Menu) -> Self {
        MenuItem::Submenu(menu)
    }

    pub fn role(role: MenuRole) -> Self {
        MenuItem::Role(role)
    }

    pub fn buttons(label: impl Into<SharedString>, buttons: impl IntoIterator<Item = MenuButton>) -> Self {
        MenuItem::Buttons { label: label.into(), buttons: buttons.into_iter().collect() }
    }

    pub fn icon(mut self, with: Icon) -> Self {
        if let MenuItem::Action { icon, .. } = &mut self {
            *icon = Some(with);
        }
        self
    }

    pub fn destructive(mut self) -> Self {
        if let MenuItem::Action { destructive, .. } = &mut self {
            *destructive = true;
        }
        self
    }

    pub fn enabled(mut self, on: bool) -> Self {
        if let MenuItem::Action { enabled, .. } = &mut self {
            *enabled = on;
        }
        self
    }

    /// Makes it a toggle, with a check mark while it is on.
    pub fn checked(mut self, on: bool) -> Self {
        if let MenuItem::Action { checked, .. } = &mut self {
            *checked = Some(on);
        }
        self
    }
}

/// Where a top-level menu sits and which system items the platform adds to it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum MenuKind {
    #[default]
    Normal,
    /// The application menu: About, Settings, Services, Hide and Quit come from the OS.
    App,
    /// Undo, Redo, Cut, Copy, Paste, Select All, Find.
    Edit,
    /// Minimize, Zoom, the window list.
    Window,
    /// The help menu, with the OS's search field on macOS.
    Help,
}

pub struct Menu {
    pub title: SharedString,
    pub kind: MenuKind,
    pub items: Vec<MenuItem>,
}

impl Menu {
    pub fn new(title: impl Into<SharedString>) -> Self {
        Self { title: title.into(), kind: MenuKind::Normal, items: Vec::new() }
    }

    /// The application menu; `items` go after About, before Services, Hide and Quit.
    pub fn app(items: impl IntoIterator<Item = MenuItem>) -> Self {
        Self { title: SharedString::default(), kind: MenuKind::App, items: items.into_iter().collect() }
    }

    /// The standard Edit menu; `items` follow the system ones.
    pub fn edit(items: impl IntoIterator<Item = MenuItem>) -> Self {
        Self { title: "Edit".into(), kind: MenuKind::Edit, items: items.into_iter().collect() }
    }

    pub fn window(items: impl IntoIterator<Item = MenuItem>) -> Self {
        Self { title: "Window".into(), kind: MenuKind::Window, items: items.into_iter().collect() }
    }

    pub fn help(items: impl IntoIterator<Item = MenuItem>) -> Self {
        Self { title: "Help".into(), kind: MenuKind::Help, items: items.into_iter().collect() }
    }

    pub fn items(mut self, items: impl IntoIterator<Item = MenuItem>) -> Self {
        self.items.extend(items);
        self
    }

    pub fn item(mut self, item: MenuItem) -> Self {
        self.items.push(item);
        self
    }
}

/// A context menu's items, built when it opens.
#[derive(Default)]
pub struct ContextMenu {
    pub items: Vec<MenuItem>,
    /// Opens with its bottom edge at the point instead of its top: a menu button at the
    /// bottom of a window, as Messages' composer "+" opens above itself.
    pub above: bool,
    /// Shows the rows' icons where the platform would hide them: macOS 27 hides menu item
    /// images unless an item asks for them, and Messages' "+" menu asks.
    pub icons_shown: bool,
}

impl ContextMenu {
    pub fn above(mut self) -> Self {
        self.above = true;
        self
    }

    pub fn show_icons(mut self) -> Self {
        self.icons_shown = true;
        self
    }

    pub fn item(mut self, label: impl Into<SharedString>, action: impl Action) -> Self {
        self.items.push(MenuItem::action(label, action));
        self
    }

    pub fn item_destructive(mut self, label: impl Into<SharedString>, action: impl Action) -> Self {
        self.items.push(MenuItem::action(label, action).destructive());
        self
    }

    pub fn separator(mut self) -> Self {
        self.items.push(MenuItem::Separator);
        self
    }

    pub fn submenu(mut self, menu: Menu) -> Self {
        self.items.push(MenuItem::Submenu(menu));
        self
    }

    /// A row of small buttons; see [`MenuItem::Buttons`].
    pub fn buttons(mut self, label: impl Into<SharedString>, buttons: impl IntoIterator<Item = MenuButton>) -> Self {
        self.items.push(MenuItem::buttons(label, buttons));
        self
    }

    pub fn entry(mut self, item: MenuItem) -> Self {
        self.items.push(item);
        self
    }
}

/// `items` without the submenus and button rows that hold nothing, and without the separators that leaves
/// leading, trailing or doubled. AppKit shows an empty submenu's row with its chevron and opens
/// nothing on hover, as a note's Move To does with no folder to move to.
pub(crate) fn prune(items: Vec<MenuItem>) -> Vec<MenuItem> {
    let mut out: Vec<MenuItem> = Vec::with_capacity(items.len());
    for item in items {
        let item = match item {
            MenuItem::Submenu(mut sub) => {
                sub.items = prune(sub.items);
                if sub.items.is_empty() {
                    continue;
                }
                MenuItem::Submenu(sub)
            }
            MenuItem::Buttons { buttons, .. } if buttons.is_empty() => continue,
            other => other,
        };
        if matches!(item, MenuItem::Separator) && out.last().is_none_or(|last| matches!(last, MenuItem::Separator)) {
            continue;
        }
        out.push(item);
    }
    if matches!(out.last(), Some(MenuItem::Separator)) {
        out.pop();
    }
    out
}

/// Reported by a backend when the user asks for a node's context menu (right click,
/// control-click, the menu key). `x`/`y` are in the node's coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ContextMenuRequested {
    pub node: nd_core::NodeId,
    pub x: f32,
    pub y: f32,
}

impl MenuItem {
    /// A copy of the item; the action is cloned through `boxed_clone`.
    pub fn duplicate(&self) -> MenuItem {
        match self {
            MenuItem::Action { label, action, icon, destructive, enabled, checked } => MenuItem::Action {
                label: label.clone(),
                action: action.boxed_clone(),
                icon: *icon,
                destructive: *destructive,
                enabled: *enabled,
                checked: *checked,
            },
            MenuItem::Submenu(menu) => MenuItem::Submenu(menu.duplicate()),
            MenuItem::Separator => MenuItem::Separator,
            MenuItem::Role(role) => MenuItem::Role(*role),
            MenuItem::Buttons { label, buttons } => {
                MenuItem::Buttons { label: label.clone(), buttons: buttons.iter().map(MenuButton::duplicate).collect() }
            }
        }
    }
}

impl Menu {
    pub fn duplicate(&self) -> Menu {
        Menu { title: self.title.clone(), kind: self.kind, items: self.items.iter().map(MenuItem::duplicate).collect() }
    }
}

thread_local! {
    static APP_MENUS: std::cell::RefCell<Vec<Menu>> = const { std::cell::RefCell::new(Vec::new()) };
}

pub(crate) fn remember_app_menus(menus: &[Menu]) {
    APP_MENUS.with(|m| *m.borrow_mut() = menus.iter().map(Menu::duplicate).collect());
}

/// The app's menu bar folded into one primary menu, for platforms without a menu bar: the
/// app menu's items first, then each menu as a submenu under its title, then Help's items.
/// System roles (Edit, Window, Quit) are left out; the window and its controls cover them.
pub fn primary_menu_items() -> Vec<MenuItem> {
    APP_MENUS.with(|menus| {
        let menus = menus.borrow();
        let own = |m: &Menu| -> Vec<MenuItem> {
            m.items.iter().filter(|i| !matches!(i, MenuItem::Role(_))).map(MenuItem::duplicate).collect()
        };
        let mut sections: Vec<Vec<MenuItem>> = Vec::new();
        let submenus: Vec<MenuItem> = menus
            .iter()
            .filter(|m| m.kind == MenuKind::Normal && !own(m).is_empty())
            .map(|m| MenuItem::Submenu(Menu { title: m.title.clone(), kind: MenuKind::Normal, items: own(m) }))
            .collect();
        sections.extend(menus.iter().filter(|m| m.kind == MenuKind::App).map(own));
        sections.push(submenus);
        sections.extend(menus.iter().filter(|m| m.kind == MenuKind::Help).map(own));
        let mut items = Vec::new();
        for section in sections.into_iter().filter(|s| !s.is_empty()) {
            if !items.is_empty() {
                items.push(MenuItem::Separator);
            }
            items.extend(section);
        }
        items
    })
}
