//! A hardware keyboard on UIKit. nd's key bindings become `UIKeyCommand`s on each window's
//! controller, which hands the pressed stroke to the app as a key-down (the AppKit backend's
//! route). The app's menus (`set_menus`) become the main menu system's menus through
//! `buildMenuWithBuilder:` on the app delegate: the iPad menu bar and the shortcut list a held
//! Command key shows. A menu item with a binding carries it as its key equivalent, and the
//! window controller leaves that stroke to the menu.

use std::cell::RefCell;

use nd_ui::{Action, KeyBinding, Keystroke, Modifiers};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::sel;
use objc2_foundation::{MainThreadMarker, NSArray, NSCopying, NSNumber, NSString};
use objc2_ui_kit::{
    UICommand, UIKeyCommand, UIKeyInputDelete, UIKeyInputDownArrow, UIKeyInputEnd, UIKeyInputEscape, UIKeyInputF2,
    UIKeyInputF3, UIKeyInputF4, UIKeyInputF5, UIKeyInputF6, UIKeyInputF7, UIKeyInputF8, UIKeyInputF9, UIKeyInputF10,
    UIKeyInputF11, UIKeyInputF12, UIKeyInputHome, UIKeyInputLeftArrow, UIKeyInputPageDown, UIKeyInputPageUp,
    UIKeyInputRightArrow, UIKeyInputUpArrow, UIKeyModifierFlags, UIMenu, UIMenuApplication, UIMenuBuilder,
    UIMenuElement, UIMenuElementAttributes, UIMenuElementState, UIMenuIdentifier, UIMenuOptions, UIMenuSystem,
};

use nd_components::{Menu, MenuItem, MenuKind};

/// The app's menus as UIKit builds them: their actions by index (a command's property list),
/// and the strokes their key equivalents take.
#[derive(Default)]
struct Menus {
    menus: Vec<Menu>,
    actions: Vec<Box<dyn Action>>,
    strokes: Vec<(String, UIKeyModifierFlags)>,
}

thread_local! {
    static MENUS: RefCell<Menus> = RefCell::default();
}

/// gpui key names to `UIKeyCommand` inputs.
fn input(key: &str) -> Option<Retained<NSString>> {
    let named: &NSString = unsafe {
        match key {
            "enter" => return Some(NSString::from_str("\r")),
            "tab" => return Some(NSString::from_str("\t")),
            "space" => return Some(NSString::from_str(" ")),
            "escape" => UIKeyInputEscape,
            // The Delete key above Return; a forward delete has no input of its own.
            "backspace" => UIKeyInputDelete,
            "up" => UIKeyInputUpArrow,
            "down" => UIKeyInputDownArrow,
            "left" => UIKeyInputLeftArrow,
            "right" => UIKeyInputRightArrow,
            "home" => UIKeyInputHome,
            "end" => UIKeyInputEnd,
            "pageup" => UIKeyInputPageUp,
            "pagedown" => UIKeyInputPageDown,
            "f2" => UIKeyInputF2,
            "f3" => UIKeyInputF3,
            "f4" => UIKeyInputF4,
            "f5" => UIKeyInputF5,
            "f6" => UIKeyInputF6,
            "f7" => UIKeyInputF7,
            "f8" => UIKeyInputF8,
            "f9" => UIKeyInputF9,
            "f10" => UIKeyInputF10,
            "f11" => UIKeyInputF11,
            "f12" => UIKeyInputF12,
            k if k.chars().count() == 1 => return Some(NSString::from_str(k)),
            _ => return None,
        }
    };
    Some(named.copy())
}

/// The gpui key name of a `UIKeyCommand` input.
fn key_of(input: &str) -> String {
    for name in [
        "enter",
        "tab",
        "space",
        "backspace",
        "escape",
        "up",
        "down",
        "left",
        "right",
        "home",
        "end",
        "pageup",
        "pagedown",
        "f2",
        "f3",
        "f4",
        "f5",
        "f6",
        "f7",
        "f8",
        "f9",
        "f10",
        "f11",
        "f12",
    ] {
        if self::input(name).is_some_and(|i| i.to_string() == input) {
            return name.to_owned();
        }
    }
    input.to_lowercase()
}

fn flags(m: &Modifiers) -> UIKeyModifierFlags {
    let mut flags = UIKeyModifierFlags::empty();
    for (on, flag) in [
        (m.platform, UIKeyModifierFlags::Command),
        (m.control, UIKeyModifierFlags::Control),
        (m.alt, UIKeyModifierFlags::Alternate),
        (m.shift, UIKeyModifierFlags::Shift),
    ] {
        if on {
            flags |= flag;
        }
    }
    flags
}

/// The input and flags of `binding` when it is one stroke a key command can carry.
fn stroke(binding: &KeyBinding) -> Option<(String, UIKeyModifierFlags)> {
    let [stroke] = binding.keystrokes() else { return None };
    if stroke.modifiers().function {
        return None;
    }
    Some((input(stroke.key())?.to_string(), flags(stroke.modifiers())))
}

/// The nd keystroke a key command was chosen with.
pub(crate) fn keystroke(command: &UIKeyCommand) -> Option<Keystroke> {
    let input = command.input()?.to_string();
    let f = command.modifierFlags();
    let modifiers = Modifiers {
        control: f.contains(UIKeyModifierFlags::Control),
        alt: f.contains(UIKeyModifierFlags::Alternate),
        shift: f.contains(UIKeyModifierFlags::Shift),
        platform: f.contains(UIKeyModifierFlags::Command),
        function: false,
    };
    let key = key_of(&input);
    let key_char = (!modifiers.platform && !modifiers.control && key.chars().count() == 1).then(|| input.clone());
    Some(Keystroke { modifiers, key, key_char })
}

/// A key command for each single-stroke binding no menu item carries. Each sends
/// `ndKeyCommand:` up the responder chain to the window's controller.
pub(crate) fn commands(mtm: MainThreadMarker, bindings: &[KeyBinding]) -> Retained<NSArray<UIKeyCommand>> {
    let taken = MENUS.with(|m| m.borrow().strokes.clone());
    let mut seen: Vec<(String, UIKeyModifierFlags)> = Vec::new();
    let mut commands = Vec::new();
    for binding in bindings.iter().rev() {
        let Some(stroke) = stroke(binding) else { continue };
        if taken.contains(&stroke) || seen.contains(&stroke) {
            continue;
        }
        let command = unsafe {
            UIKeyCommand::keyCommandWithInput_modifierFlags_action(
                &NSString::from_str(&stroke.0),
                stroke.1,
                sel!(ndKeyCommand:),
                mtm,
            )
        };
        commands.push(command);
        seen.push(stroke);
    }
    NSArray::from_retained_slice(&commands)
}

/// Replaces the app's menus and asks UIKit to rebuild the main menu.
pub(crate) fn set_menus(mtm: MainThreadMarker, menus: Vec<Menu>) {
    MENUS.with(|m| *m.borrow_mut() = Menus { menus, ..Menus::default() });
    UIMenuSystem::mainSystem(mtm).setNeedsRebuild();
}

/// The action of the menu command whose property list is `index`.
pub(crate) fn menu_action(index: usize) -> Option<Box<dyn Action>> {
    MENUS.with(|m| m.borrow().actions.get(index).map(|a| a.boxed_clone()))
}

/// Adds the app's menus to the main menu: the app menu's items at the start of the
/// application menu, the other menus after it in order. Edit, Window and the roles stay the
/// system's.
pub(crate) fn build(builder: &ProtocolObject<dyn UIMenuBuilder>, bindings: &[KeyBinding]) {
    let mtm = MainThreadMarker::new().expect("menus build on the main thread");
    MENUS.with(|m| {
        let mut m = m.borrow_mut();
        let menus = std::mem::take(&mut m.menus);
        m.actions.clear();
        m.strokes.clear();
        let mut after: Retained<UIMenuIdentifier> = unsafe { UIMenuApplication }.copy();
        for menu in &menus {
            let children = elements(mtm, &mut m, &menu.items, bindings);
            if children.is_empty() {
                continue;
            }
            match menu.kind {
                MenuKind::App => {
                    let group = inline(mtm, children);
                    builder.insertChildMenu_atStartOfMenuForIdentifier(&group, unsafe { UIMenuApplication });
                }
                MenuKind::Normal | MenuKind::Edit | MenuKind::Window | MenuKind::Help => {
                    let id = NSString::from_str(&format!("nd.menu.{}", menu.title));
                    let ui = UIMenu::menuWithTitle_image_identifier_options_children(
                        &NSString::from_str(&menu.title),
                        None,
                        Some(&id),
                        UIMenuOptions::empty(),
                        &NSArray::from_retained_slice(&children),
                        mtm,
                    );
                    builder.insertSiblingMenu_afterMenuForIdentifier(&ui, &after);
                    after = id;
                }
            }
        }
        m.menus = menus;
    });
}

fn inline(mtm: MainThreadMarker, children: Vec<Retained<UIMenuElement>>) -> Retained<UIMenu> {
    UIMenu::menuWithTitle_image_identifier_options_children(
        &NSString::new(),
        None,
        None,
        UIMenuOptions::DisplayInline,
        &NSArray::from_retained_slice(&children),
        mtm,
    )
}

/// `items` as commands; separators split them into inline groups. A command's property list is
/// its action's index, and its key equivalent the action's first single-stroke binding.
fn elements(
    mtm: MainThreadMarker,
    m: &mut Menus,
    items: &[MenuItem],
    bindings: &[KeyBinding],
) -> Vec<Retained<UIMenuElement>> {
    let mut groups: Vec<Vec<Retained<UIMenuElement>>> = vec![Vec::new()];
    for item in items {
        match item {
            MenuItem::Separator => groups.push(Vec::new()),
            MenuItem::Submenu(menu) => {
                let children = elements(mtm, m, &menu.items, bindings);
                let sub = UIMenu::menuWithTitle_children(
                    &NSString::from_str(&menu.title),
                    &NSArray::from_retained_slice(&children),
                    mtm,
                );
                groups.last_mut().expect("a group").push(Retained::into_super(sub));
            }
            MenuItem::Action { label, action, icon, destructive, enabled, checked } => {
                let index = m.actions.len();
                m.actions.push(action.boxed_clone());
                let image = icon.as_ref().and_then(|i| crate::icons::symbol(i.lucide()));
                let title = NSString::from_str(label);
                let list = NSNumber::new_usize(index);
                let list: &AnyObject = &list;
                let binding = bindings
                    .iter()
                    .rev()
                    .filter(|b| b.action().partial_eq(&**action))
                    .find_map(stroke)
                    .filter(|s| !m.strokes.contains(s));
                let command: Retained<UICommand> = match binding {
                    Some(stroke) => {
                        let key = unsafe {
                            UIKeyCommand::commandWithTitle_image_action_input_modifierFlags_propertyList(
                                &title,
                                image.as_deref(),
                                sel!(ndMenuCommand:),
                                &NSString::from_str(&stroke.0),
                                stroke.1,
                                Some(list),
                                mtm,
                            )
                        };
                        m.strokes.push(stroke);
                        Retained::into_super(key)
                    }
                    None => unsafe {
                        UICommand::commandWithTitle_image_action_propertyList(
                            &title,
                            image.as_deref(),
                            sel!(ndMenuCommand:),
                            Some(list),
                            mtm,
                        )
                    },
                };
                let mut attributes = UIMenuElementAttributes::empty();
                if *destructive {
                    attributes |= UIMenuElementAttributes::Destructive;
                }
                if !enabled {
                    attributes |= UIMenuElementAttributes::Disabled;
                }
                command.setAttributes(attributes);
                if *checked {
                    command.setState(UIMenuElementState::On);
                }
                groups.last_mut().expect("a group").push(Retained::into_super(command));
            }
            MenuItem::Role(_) => {}
        }
    }
    groups.retain(|g| !g.is_empty());
    if groups.len() == 1 {
        return groups.pop().expect("one group");
    }
    groups.into_iter().map(|g| Retained::into_super(inline(mtm, g))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use nd_gpui::gpui;

    gpui::actions!(keys_test, [Palette, Back]);

    #[test]
    fn bindings_map_to_key_command_inputs_and_back() {
        let cmd_k = stroke(&KeyBinding::new("cmd-shift-k", Palette, None));
        assert_eq!(cmd_k, Some(("k".to_owned(), UIKeyModifierFlags::Command | UIKeyModifierFlags::Shift)));
        for key in ["escape", "up", "pagedown", "f12", "enter", "tab", "space", "backspace", "/"] {
            let (input, flags) = stroke(&KeyBinding::new(key, Back, None)).expect(key);
            assert!(flags.is_empty(), "{key}");
            assert_eq!(key_of(&input), key);
        }
        assert_eq!(stroke(&KeyBinding::new("cmd-k cmd-s", Back, None)), None, "chords stay with nd");
    }
}
