//! Ctrl-Tab in document strips (`TabStyle::Strip`).

use std::collections::HashMap;

use nd_components::{TabChanged, TabStripProps, TabStyle};
use nd_core::{NodeId, WindowId};
use nd_theme::Preset;
use nd_ui::{Keystroke, Modality, OverlayProps};

use crate::backend::{GpuiBackend, Node};
use crate::gestures::hidden;

impl GpuiBackend {
    /// Ctrl-Tab and Ctrl-Shift-Tab select the next tab and the one before in the document strip the
    /// focus is in, around its ends, when nd's bindings left the key alone. Adwaita's strips take
    /// Ctrl-Page Up/Down too, as AdwTabView's do; the macOS look's take none, as AppKit leaves
    /// the key to window tabs.
    pub(crate) fn strip_key_last(&self, window: WindowId, focused: Option<NodeId>, keystroke: &Keystroke) -> bool {
        let Some(step) = tab_step(keystroke) else { return false };
        let state = self.state.borrow();
        match state.theme.window_theme(window).preset {
            Preset::MacOs => return false,
            Preset::Fluent if keystroke.key != "tab" => return false,
            _ => {}
        }
        let Some(root) = state.windows.get(&window).and_then(|w| w.root) else { return false };
        let Some(id) = strip_in_scope(&state.nodes, root, focused) else { return false };
        let Some(props) = strip_props(&state.nodes, id) else { return false };
        let Some(at) = props.selected_index() else { return false };
        let next = (at as isize + step).rem_euclid(props.tabs.len() as isize) as usize;
        state.events.emitter(id).emit(TabChanged { id: props.tabs[next].id.clone() });
        true
    }
}

/// The tab a key moves to from the selected one: Ctrl-Tab and Ctrl-Page Down the next,
/// Ctrl-Shift-Tab and Ctrl-Page Up the one before. With Shift the Page keys select nothing:
/// AdwTabView moves the tab with them.
pub(crate) fn tab_step(keystroke: &Keystroke) -> Option<isize> {
    let m = &keystroke.modifiers;
    if !m.control || m.alt || m.platform {
        return None;
    }
    match keystroke.key.as_str() {
        "tab" if m.shift => Some(-1),
        "tab" => Some(1),
        "pageup" if !m.shift => Some(-1),
        "pagedown" if !m.shift => Some(1),
        _ => None,
    }
}

/// A document strip with a tab to move to.
fn strip_props(nodes: &HashMap<NodeId, Node>, id: NodeId) -> Option<&TabStripProps> {
    let props = nodes.get(&id)?.props.downcast_ref::<TabStripProps>()?;
    (props.presentation == TabStyle::Strip && props.enabled && props.tabs.len() > 1).then_some(props)
}

/// The document strip whose tabs hold `focused`: the nearest that has it, or that is a sibling
/// of it or of what it is in, short of the overlay it is in. With no focus, the window's only
/// strip, unless an overlay is open.
fn strip_in_scope(nodes: &HashMap<NodeId, Node>, root: NodeId, focused: Option<NodeId>) -> Option<NodeId> {
    let is_strip = |id: &NodeId| strip_props(nodes, *id).is_some();
    let is_overlay = |id: &NodeId| {
        nodes
            .get(id)
            .and_then(|n| n.props.downcast_ref::<OverlayProps>())
            .is_some_and(|o| o.modality != Modality::Passive)
    };
    if let Some(mut at) = focused {
        loop {
            if is_strip(&at) {
                return Some(at);
            }
            let node = nodes.get(&at)?;
            let shown = |id: &&NodeId| nodes.get(id).is_some_and(|n| !hidden(n));
            if let Some(strip) = node.children.iter().filter(shown).find(|id| is_strip(id)) {
                return Some(*strip);
            }
            if is_overlay(&at) {
                return None;
            }
            at = node.parent?;
        }
    }
    let (mut only, mut next) = (None, vec![root]);
    while let Some(id) = next.pop() {
        let Some(node) = nodes.get(&id).filter(|n| !hidden(n)) else { continue };
        if is_overlay(&id) || (is_strip(&id) && only.replace(id).is_some()) {
            return None;
        }
        next.extend(&node.children);
    }
    only
}
