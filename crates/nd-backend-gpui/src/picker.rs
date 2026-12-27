//! The emoji picker an app opens itself ([`nd_components::emoji_picker`]): the text area's own
//! picker ([`crate::forms::emoji`]) as a popover at an element, or where a menu just was. It holds
//! GPUI focus while it is open, so what is typed searches and never reaches the field under it.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use nd_components::emoji::EmojiCallback;
use nd_components::{CommandPaletteProps, EmojiAnchor, EmojiPicker};
use nd_core::semantic::{Role, SemanticNode};
use nd_core::{NodeId, Rect, WindowId};
use nd_gpui::gpui::{self, Anchor, AnyElement, InteractiveElement, IntoElement, ParentElement, Styled, div, point, px};
use nd_ui::semantics::part_id;
use nd_ui::{Modality, OverlayProps, Placement};

use crate::backend::GpuiBackend;
use crate::forms::emoji;
use crate::render::Build;
use crate::ties::Tie;

/// The gap between the anchor and the picker.
const GAP: f32 = 4.;

struct Open {
    picker: emoji::Picker,
    /// The element it opened at, which it follows; a menu's place stays put.
    node: Option<NodeId>,
    /// What the menu it took the place of was opened for.
    owner: Option<Tie>,
    /// The anchor in window coordinates as last seen: an element can leave while the picker is up.
    at: Cell<Rect>,
    placement: Placement,
    /// The palettes and overlays that were open under it.
    under: HashSet<NodeId>,
    done: EmojiCallback,
}

/// Every window's open picker.
#[derive(Default)]
pub(crate) struct Pickers {
    open: HashMap<WindowId, Open>,
    /// Where each window's last menu was, for [`EmojiAnchor::Menu`]: a point at the corner it
    /// hung from, the side it hung on, and what it was opened for.
    menus: HashMap<WindowId, (Rect, Placement, Option<Tie>)>,
    /// How often the app closed each window's picker: one asked for before that does not open.
    cancelled: HashMap<WindowId, u64>,
    focus: HashMap<WindowId, gpui::FocusHandle>,
    /// What had GPUI focus before the picker took it.
    previous: HashMap<WindowId, Option<gpui::FocusHandle>>,
}

pub(crate) type Shared = Rc<RefCell<Pickers>>;

/// The side of `anchor` a card `height` tall opens on: the one asked for, unless it only fits the
/// other way.
fn side(placement: Placement, anchor: Rect, height: f32, viewport: f32) -> Placement {
    let below = viewport - (anchor.origin.y + anchor.size.height) - GAP;
    let above = anchor.origin.y - GAP;
    match placement {
        Placement::Below if height > below && above > below => Placement::Above,
        Placement::Above if height > above && below > above => Placement::Below,
        other => other,
    }
}

/// Where the picker's corner goes, and which corner.
fn corner(placement: Placement, a: Rect) -> ((f32, f32), Anchor) {
    let (left, top) = (a.origin.x, a.origin.y);
    let (right, bottom) = (left + a.size.width, top + a.size.height);
    match placement {
        Placement::Below => ((left, bottom + GAP), Anchor::TopLeft),
        Placement::Above => ((left, top - GAP), Anchor::BottomLeft),
        Placement::Leading => ((left - GAP, top), Anchor::TopRight),
        Placement::Trailing => ((right + GAP, top), Anchor::TopLeft),
    }
}

impl GpuiBackend {
    /// Remembers where the menu that just closed on a pick was.
    pub(crate) fn note_menu(&self, window: WindowId, shown: Rect, above: bool, owner: Option<Tie>) {
        let (y, placement) = if above {
            (shown.origin.y + shown.size.height + GAP, Placement::Above)
        } else {
            (shown.origin.y - GAP, Placement::Below)
        };
        self.pickers.borrow_mut().menus.insert(window, (Rect::new(shown.origin.x, y, 0., 0.), placement, owner));
    }

    /// The window's next press or key ends the answer to the menu's action.
    pub(crate) fn forget_menu(&self, window: WindowId) {
        self.pickers.borrow_mut().menus.remove(&window);
    }

    pub(crate) fn open_picker(
        &self,
        window: WindowId,
        EmojiPicker { anchor, placement, selected, recents }: EmojiPicker,
        done: EmojiCallback,
    ) {
        self.close_picker(window);
        let picker = emoji::Picker::new(selected.as_deref(), recents.as_deref());
        match anchor {
            EmojiAnchor::Element(id) => {
                let backend = self.clone();
                let asked = self.cancelled(window);
                self.defer(move |cx| {
                    if backend.cancelled(window) != asked {
                        return done(None, cx);
                    }
                    let node = cx.node_with_id(window, &id).map(|(node, _)| node);
                    let at = node.and_then(|n| backend.bounds(n));
                    backend.show_picker(window, picker, (node, None), (at, placement), done);
                });
            }
            EmojiAnchor::Menu => {
                let menu = self.pickers.borrow().menus.get(&window).cloned();
                if menu.is_some() {
                    // Space on a toggle runs its action and leaves the menu open.
                    self.close_menu(window);
                }
                let (at, side, owner) = menu.map_or((None, placement, None), |(at, side, of)| (Some(at), side, of));
                self.show_picker(window, picker, (None, owner), (at, side), done);
            }
        }
    }

    fn show_picker(
        &self,
        window: WindowId,
        picker: emoji::Picker,
        (node, owner): (Option<NodeId>, Option<Tie>),
        (at, placement): (Option<Rect>, Placement),
        done: EmojiCallback,
    ) {
        let Some(at) = at else { return self.defer(move |cx| done(None, cx)) };
        self.close_picker(window);
        let under = self.surfaces(window);
        let open = Open { picker, node, owner, at: Cell::new(at), placement, under, done };
        self.pickers.borrow_mut().open.insert(window, open);
        self.state.borrow_mut().dirty.insert(window);
        self.wake();
    }

    /// The window's open palettes and the overlays that take input.
    fn surfaces(&self, window: WindowId) -> HashSet<NodeId> {
        let open: Vec<NodeId> = {
            let state = self.state.borrow();
            let takes_input = |n: &crate::backend::Node| match n.props.downcast_ref::<OverlayProps>() {
                Some(overlay) => overlay.modality != Modality::Passive,
                None => n.props.downcast_ref::<CommandPaletteProps>().is_some_and(|p| p.open),
            };
            state.nodes.iter().filter(|(_, n)| takes_input(n)).map(|(id, _)| *id).collect()
        };
        open.into_iter().filter(|n| self.window_of(*n) == Some(window)).collect()
    }

    /// Closes the picker once a dialog, palette or overlay opened over it: the keyboard is theirs.
    fn yield_picker(&self, window: WindowId) {
        if !self.picker_open(window) {
            return;
        }
        let now = self.surfaces(window);
        let covered = self.pickers.borrow_mut().open.get_mut(&window).is_some_and(|o| {
            let covered = !now.is_subset(&o.under);
            // A palette keeps its node, so one that closed counts as new when it opens again.
            o.under = now;
            covered
        });
        if covered || self.dialog_covers(window) {
            self.close_picker(window);
        }
    }

    /// Whether the window shows an emoji picker the app opened.
    pub fn picker_open(&self, window: WindowId) -> bool {
        self.pickers.borrow().open.contains_key(&window)
    }

    /// Closes the window's picker and answers with `picked`.
    fn answer_picker(&self, window: WindowId, picked: Option<&'static str>) {
        let Some(open) = self.pickers.borrow_mut().open.remove(&window) else { return };
        if let Some(e) = picked {
            open.picker.used(e);
        }
        self.state.borrow_mut().dirty.insert(window);
        self.defer(move |cx| (open.done)(picked.map(Into::into), cx));
    }

    pub(crate) fn close_picker(&self, window: WindowId) {
        self.answer_picker(window, None);
    }

    fn cancelled(&self, window: WindowId) -> u64 {
        self.pickers.borrow().cancelled.get(&window).copied().unwrap_or_default()
    }

    /// Closes the window's picker, and the one an earlier call in this update is about to open.
    pub(crate) fn cancel_pickers(&self, window: WindowId) {
        *self.pickers.borrow_mut().cancelled.entry(window).or_default() += 1;
        self.close_picker(window);
    }

    pub(crate) fn picker_owner_is(&self, window: WindowId, gone: &dyn Fn(&Tie) -> bool) -> bool {
        self.pickers.borrow().open.get(&window).and_then(|o| o.owner.as_ref()).is_some_and(gone)
    }

    pub(crate) fn forget_menu_if(&self, window: WindowId, gone: &dyn Fn(&Tie) -> bool) {
        let mut pickers = self.pickers.borrow_mut();
        if pickers.menus.get(&window).and_then(|(.., owner)| owner.as_ref()).is_some_and(gone) {
            pickers.menus.remove(&window);
        }
    }

    /// Whether the window's open picker takes `key` as an answer; `None` when none is open.
    pub(crate) fn picker_answers(&self, window: WindowId, key: &str) -> Option<bool> {
        self.pickers.borrow().open.get(&window).map(|o| o.picker.answers(key))
    }

    /// Which emoji the open picker offers. Its arrows move among them.
    pub(crate) fn picker_shows(&self, window: WindowId) -> Option<u64> {
        self.pickers.borrow().open.get(&window).map(|o| o.picker.shows())
    }

    pub(crate) fn forget_picker(&self, window: WindowId) {
        self.close_picker(window);
        let mut p = self.pickers.borrow_mut();
        p.menus.remove(&window);
        p.cancelled.remove(&window);
        p.focus.remove(&window);
        p.previous.remove(&window);
    }

    /// A key while the picker is open: all of them are its own but the app's shortcuts, as in a
    /// dialog.
    pub(crate) fn picker_key(&self, window: WindowId, keystroke: &gpui::Keystroke) -> bool {
        self.yield_picker(window);
        let outcome = match self.pickers.borrow_mut().open.get_mut(&window) {
            Some(open) => open.picker.key(keystroke),
            None => return false,
        };
        match outcome {
            emoji::Outcome::Pass if keystroke.modifiers.platform || keystroke.modifiers.control => return false,
            emoji::Outcome::Pass | emoji::Outcome::Handled => {
                self.state.borrow_mut().dirty.insert(window);
            }
            emoji::Outcome::Close => self.close_picker(window),
            emoji::Outcome::Pick(e) => self.answer_picker(window, Some(e)),
        }
        true
    }

    /// Gives the open picker GPUI focus, and hands it back once it closed. Before the window
    /// builds.
    pub(crate) fn prepare_picker(&self, id: WindowId, window: &mut gpui::Window, cx: &mut gpui::App) {
        self.yield_picker(id);
        let mut p = self.pickers.borrow_mut();
        if p.open.contains_key(&id) {
            let focus = p.focus.entry(id).or_insert_with(|| cx.focus_handle()).clone();
            if !focus.is_focused(window) {
                p.previous.entry(id).or_insert_with(|| window.focused(cx));
                drop(p);
                self.follow_focus(id, &focus, window, cx);
            }
        } else if let Some(previous) = p.previous.remove(&id) {
            let ours = p.focus.get(&id).is_some_and(|f| f.is_focused(window));
            drop(p);
            match previous {
                Some(previous) if ours => self.follow_focus(id, &previous, window, cx),
                None if ours => window.blur(cx),
                _ => {}
            }
        }
    }

    pub(crate) fn picker_node(&self, window: WindowId, root: NodeId) -> Option<SemanticNode> {
        let p = self.pickers.borrow();
        let open = p.open.get(&window)?;
        // Past the parts a dialog on the same root numbers from 0.
        const FIRST: usize = 1 << 16;
        let node = |part, role, kind: &str, name: String, children| SemanticNode {
            id: part_id(root, FIRST + part),
            role,
            kind: kind.into(),
            name,
            value: None,
            test_id: None,
            placeholder: None,
            enabled: true,
            focused: false,
            checked: None,
            selected: None,
            expanded: None,
            bounds: None,
            visible: true,
            children,
        };
        let mut search = node(1, Role::SearchBox, "SearchField", "Search Emoji".into(), Vec::new());
        search.value = Some(open.picker.query().to_owned());
        search.focused = true;
        let mut children = vec![search];
        let (on, chosen) = (open.picker.highlighted(), open.picker.selected());
        children.extend(on.map(|name| {
            let mut n = node(2, Role::ListItem, "Emoji", name.to_owned(), Vec::new());
            n.selected = Some(true);
            n.checked = (chosen == on).then_some(true);
            n
        }));
        children.extend(chosen.filter(|_| chosen != on).map(|name| {
            let mut n = node(3, Role::ListItem, "Emoji", name.to_owned(), Vec::new());
            n.checked = Some(true);
            n
        }));
        Some(node(0, Role::Dialog, "EmojiPicker", "Emoji".into(), children))
    }
}

impl Build<'_> {
    /// The window's open picker, over everything in it.
    pub(crate) fn emoji_picker(&self, window: &gpui::Window) -> Option<AnyElement> {
        let pickers = self.backend.pickers.borrow();
        let open = pickers.open.get(&self.window_id)?;
        if let Some(now) = open.node.and_then(|n| self.backend.bounds(n)) {
            open.at.set(now);
        }
        let theme = self.theme();
        let look = self.popover_look();
        let at = open.at.get();
        let placement = side(open.placement, at, emoji::height(look), window.viewport_size().height.as_f32());
        let ((x, y), anchor) = corner(placement, at);
        let id = self.window_id;
        let host = emoji::Host {
            with: {
                let backend = self.backend.clone();
                Rc::new(move |f: &mut dyn FnMut(&mut emoji::Picker)| {
                    backend.pickers.borrow_mut().open.get_mut(&id).map(|o| f(&mut o.picker)).is_some()
                })
            },
            pick: {
                let (backend, wake) = (self.backend.clone(), self.wake.clone());
                Rc::new(move |e, _, cx| {
                    backend.answer_picker(id, Some(e));
                    wake(cx);
                })
            },
            close: {
                let (backend, wake) = (self.backend.clone(), self.wake.clone());
                Rc::new(move |_, cx| {
                    backend.close_picker(id);
                    wake(cx);
                })
            },
            #[cfg(target_os = "linux")]
            dark: theme.is_dark(),
            time: self.selection_time(),
        };
        let backend = self.backend.clone();
        let popover = emoji::popover(
            &open.picker,
            host,
            point(px(x), px(y)),
            anchor,
            look,
            theme.preset == nd_theme::Preset::Fluent,
            crate::overlay::MENU_PRIORITY,
            move |_| backend.swallow_release(id),
            window,
        );
        let mut holder = div().absolute().top_0().left_0();
        if let Some(focus) = pickers.focus.get(&id) {
            holder = holder.track_focus(focus);
        }
        Some(holder.child(popover).into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_picker_flips_only_to_the_side_with_more_room() {
        let near_bottom = Rect::new(10., 700., 40., 20.);
        assert_eq!(side(Placement::Below, near_bottom, 400., 800.), Placement::Above);
        assert_eq!(side(Placement::Below, near_bottom, 40., 800.), Placement::Below);
        let near_top = Rect::new(10., 20., 40., 20.);
        assert_eq!(side(Placement::Above, near_top, 400., 800.), Placement::Below);
        assert_eq!(side(Placement::Below, near_top, 900., 800.), Placement::Below, "neither side fits: more room wins");
        assert_eq!(side(Placement::Trailing, near_bottom, 400., 800.), Placement::Trailing);
    }
}
