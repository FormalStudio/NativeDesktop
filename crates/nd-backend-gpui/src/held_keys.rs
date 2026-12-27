//! A key belongs to what was on top when it went down. Return, Space and Escape answer a menu, an
//! emoji picker, a palette or a dialog only with a press that starts while it is open, and one that
//! closed it reaches nothing under it until it is let go.

use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::rc::Rc;

use nd_components::forms::{ComboBoxProps, SelectProps};
use nd_core::time::Instant;
use nd_core::{NodeId, WindowId};
use nd_gpui::gpui::{self, AnyElement, App, Bounds, ElementId, IntoElement, Pixels, Styled};
use nd_ui::App as NdApp;

use crate::backend::{GpuiBackend, Node};

/// What takes the keys in each window, and when the user turned them to it.
#[derive(Default)]
pub(crate) struct KeyTurns {
    /// The input that moved the keys since the window's last frame.
    turned: HashMap<WindowId, Instant>,
    /// What had them in that frame, and the input that turned them there.
    last: HashMap<WindowId, (Vec<Target>, Option<Instant>)>,
}

pub(crate) type SharedKeyTurns = Rc<RefCell<KeyTurns>>;

/// Something Return acts on, and what it stands for.
type Target = (ElementId, u64);

/// Where the keys go in a window, as far as input moves them there and then.
#[derive(PartialEq)]
pub(crate) struct KeysAt {
    focused: Option<NodeId>,
    menu: Option<(u64, Vec<usize>)>,
    picker: bool,
}

pub(crate) fn hash(of: impl Hash) -> u64 {
    let mut hasher = DefaultHasher::new();
    of.hash(&mut hasher);
    hasher.finish()
}

/// What tells the parts of a node that go by their place in a list from those of another list.
fn parts(node: &Node) -> Option<u64> {
    let options = node.props.downcast_ref::<SelectProps>().map(|p| &p.options);
    options.or_else(|| node.props.downcast_ref::<ComboBoxProps>().map(|p| &p.options)).map(hash)
}

/// Draws `inner`, whose controls go by names that other things have too, as what `of` stands for.
pub(crate) fn standing_for(of: impl Hash, inner: impl IntoElement) -> AnyElement {
    StandingFor { of: hash(of), inner: inner.into_any_element() }.into_any_element()
}

/// Placed in something that Return picks from while the focus stays on `node`. It `shows`
/// something else when it offers other things.
pub(crate) fn takes_return(node: NodeId, shows: u64) -> impl IntoElement {
    let name = move |_, window: &mut gpui::Window, _: &mut App| {
        window.with_control_generation(shows, |window| {
            window.insert_key_control(ElementId::NamedInteger("nd-popover".into(), node.0), None, false);
        });
    };
    gpui::canvas(name, |_, (), _, _| ()).absolute().size_0()
}

struct StandingFor {
    of: u64,
    inner: AnyElement,
}

impl IntoElement for StandingFor {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl gpui::Element for StandingFor {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&gpui::GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        window: &mut gpui::Window,
        cx: &mut App,
    ) -> (gpui::LayoutId, ()) {
        (self.inner.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&gpui::GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        window: &mut gpui::Window,
        cx: &mut App,
    ) {
        let generation = hash((window.control_generation(), self.of));
        window.with_control_generation(generation, |window| self.inner.prepaint(window, cx));
    }

    fn paint(
        &mut self,
        _: Option<&gpui::GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut gpui::Window,
        cx: &mut App,
    ) {
        self.inner.paint(window, cx);
    }
}

impl GpuiBackend {
    /// Another number for `node` in `window` means that it stands for something else since.
    pub(crate) fn generation(&self, window: WindowId, node: NodeId) -> Option<u64> {
        let generation = *self.laid.borrow().key_nodes.get(&window)?.generations.get(&node)?;
        let state = self.state.borrow();
        Some(state.nodes.get(&node).and_then(parts).map_or(generation, |parts| hash((generation, parts))))
    }

    /// What Return acts on in `window`, and whether Space and Delete are text for it.
    fn key_targets(&self, window: WindowId) -> (Vec<Target>, bool) {
        if let Some(menu) = self.state.borrow().menus.get(&window) {
            return (vec![("nd-menu".into(), hash((menu.serial, &menu.open)))], false);
        }
        if let Some(shows) = self.picker_shows(window) {
            return (vec![("nd-emoji-picker".into(), shows)], true);
        }
        if let Some(serial) = self.dialog_serial(window) {
            return (vec![("nd-dialog".into(), serial)], false);
        }
        if let Some(palette) = self.palette_target(window) {
            return (palette.map(|row| (row, 0)).into_iter().collect(), true);
        }
        let acting = self.laid.borrow().key_nodes.get(&window).map(|nodes| nodes.acting.clone()).unwrap_or_default();
        let target = |node| (crate::render::control_id(node), self.generation(window, node).unwrap_or_default());
        (acting.into_iter().map(target).collect(), false)
    }

    /// Names to GPUI what takes keys in `window`: a Return made before it did is not for it.
    pub(crate) fn name_controls(&self, window: WindowId) -> AnyElement {
        let (targets, edits_text) = self.key_targets(window);
        let turned_at = {
            let mut turns = self.key_turns.borrow_mut();
            let turned = turns.turned.remove(&window);
            let last = turns.last.entry(window).or_default();
            if last.0 != targets {
                *last = (targets.clone(), turned);
            }
            last.1
        };
        let rows = self.palette_rows(window);
        let name = move |_, window: &mut gpui::Window, _: &mut App| {
            window.with_control_generation(0, |window| {
                for row in &rows {
                    window.insert_control(row.clone(), Bounds::default());
                }
            });
            for (name, generation) in &targets {
                window.with_control_generation(*generation, |window| {
                    window.insert_key_control(name.clone(), turned_at, edits_text);
                });
            }
        };
        gpui::canvas(name, |_, (), _, _| ()).absolute().size_0().into_any_element()
    }

    pub(crate) fn keys_at(&self, window: WindowId, app: &NdApp) -> KeysAt {
        KeysAt {
            focused: app.focused(window),
            menu: self.state.borrow().menus.get(&window).map(|menu| (menu.serial, menu.open.clone())),
            picker: self.picker_open(window),
        }
    }

    /// The user moved the keys in `window` with an input made `at`. A Return made after that, and
    /// before the app showed where they went, is for what they went to if it was on screen.
    pub(crate) fn keys_turned(&self, window: WindowId, at: Option<Instant>) {
        if let Some(at) = at {
            self.key_turns.borrow_mut().turned.insert(window, at);
        }
    }

    /// Gives `focus` GPUI's focus on behalf of the input that moved the keys, if one did.
    pub(crate) fn follow_focus(
        &self,
        id: WindowId,
        focus: &gpui::FocusHandle,
        window: &mut gpui::Window,
        cx: &mut App,
    ) {
        let turned = self.key_turns.borrow().turned.get(&id).copied();
        match turned {
            Some(at) => window.with_input_made_at(at, |window| window.focus(focus, cx)),
            None => window.focus(focus, cx),
        }
    }

    pub(crate) fn forget_key_turns(&self, window: WindowId) {
        let mut turns = self.key_turns.borrow_mut();
        turns.turned.remove(&window);
        turns.last.remove(&window);
    }

    /// Whether `key`, just pressed or repeating while it is `held`, goes no further.
    pub(crate) fn holds_key(&self, window: WindowId, key: &str, held: bool) -> bool {
        let answers = self.answers(window, key);
        if answers {
            self.take_key(key);
        }
        let mut taken = self.taken_key.borrow_mut();
        if !held && !answers {
            // Another key, or a modifier tapped meanwhile, does not let go of the one taken.
            taken.take_if(|taken| taken == key);
        }
        held && taken.as_deref() == Some(key)
    }

    /// `key` answered a surface that takes its keys itself, or repeated into it.
    pub(crate) fn take_key(&self, key: &str) {
        *self.taken_key.borrow_mut() = Some(key.to_owned());
    }

    /// Whether what is on top in `window` takes `key` as an answer, not as text.
    fn answers(&self, window: WindowId, key: &str) -> bool {
        if !matches!(key, "enter" | "escape" | "space") {
            return false;
        }
        if let Some(menu) = self.state.borrow().menus.get(&window) {
            return key != "space" || !menu.typing();
        }
        if let Some(answers) = self.picker_answers(window, key) {
            return answers;
        }
        self.dialog_covers(window) || (key != "space" && self.palette_covers(window))
    }
}
